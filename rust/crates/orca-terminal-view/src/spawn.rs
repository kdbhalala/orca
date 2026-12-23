use super::*;
impl TerminalSession {
    /// Spawns a local shell in `cwd` inheriting the current process environment.
    pub fn spawn_shell_in_dir(
        cwd: &std::path::Path,
        cols: usize,
        rows: usize,
        scrollback: usize,
    ) -> Result<Self, TerminalSessionError> {
        Self::restore_shell(cwd, cols, rows, scrollback, None)
    }
    pub fn restore_shell(
        cwd: &std::path::Path,
        cols: usize,
        rows: usize,
        scrollback: usize,
        saved: Option<(&str, u64)>,
    ) -> Result<Self, TerminalSessionError> {
        Self::shell_with(cwd, cols, rows, scrollback, saved, &[])
    }

    /// A shell that also gets `env`, as a setup script's terminal does.
    pub fn spawn_shell_with_env(
        cwd: &std::path::Path,
        env: &[(String, String)],
        scrollback: usize,
    ) -> Result<Self, TerminalSessionError> {
        Self::shell_with(cwd, 120, 36, scrollback, None, env)
    }

    fn shell_with(
        cwd: &std::path::Path,
        cols: usize,
        rows: usize,
        scrollback: usize,
        saved: Option<(&str, u64)>,
        env: &[(String, String)],
    ) -> Result<Self, TerminalSessionError> {
        let req = ShellRequest {
            cwd: Some(cwd.to_path_buf()),
            ..Default::default()
        };
        let env_opts = PtyEnvOptions {
            inherited: std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .collect(),
            requested: env.iter().cloned().collect(),
            ..Default::default()
        };
        let size = GridSize::clamped(cols, rows);
        let (opts, _) =
            PtyOptions::from_shell(&req, &env_opts, size.cols as u16, size.rows as u16)?;
        Self::launch(opts, scrollback, saved)
    }

    /// Spawns a resolved executable directly in `cwd` without a shell string.
    /// Uses the same effective `PATH` (including login-shell entries) that agent discovery uses.
    pub fn spawn_program_in_dir(
        program: &std::path::Path,
        args: &[String],
        cwd: &std::path::Path,
        cols: usize,
        rows: usize,
        scrollback: usize,
    ) -> Result<Self, TerminalSessionError> {
        let size = GridSize::clamped(cols, rows);
        let mut inherited: std::collections::BTreeMap<String, String> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect();
        if let Some(eff_path) = orca_os::process::effective_path()
            && let Some(path_str) = eff_path.to_str()
        {
            inherited.retain(|k, _| !k.eq_ignore_ascii_case("PATH"));
            inherited.insert("PATH".to_owned(), path_str.to_owned());
        }
        let env_opts = PtyEnvOptions {
            inherited,
            ..Default::default()
        };
        let env = orca_pty::build_pty_env(&env_opts);
        let opts = PtyOptions {
            shell_path: program.to_string_lossy().into_owned(),
            shell_args: args.to_vec(),
            cwd: cwd.to_path_buf(),
            env,
            cols: size.cols as u16,
            rows: size.rows as u16,
        };
        Self::spawn_pty(opts, scrollback)
    }

    /// Spawns a local shell via `orca-pty` using `ShellRequest`.
    pub fn spawn_shell(
        req: &ShellRequest,
        env_opts: &PtyEnvOptions,
        cols: usize,
        rows: usize,
        scrollback: usize,
    ) -> Result<Self, TerminalSessionError> {
        let size = GridSize::clamped(cols, rows);
        let (pty_opts, _startup) =
            PtyOptions::from_shell(req, env_opts, size.cols as u16, size.rows as u16)?;
        Self::spawn_pty(pty_opts, scrollback)
    }

    /// Spawns an explicit `PtyOptions` command through `orca-pty`.
    pub fn spawn_pty(opts: PtyOptions, scrollback: usize) -> Result<Self, TerminalSessionError> {
        Self::launch(opts, scrollback, None)
    }
    fn launch(
        mut opts: PtyOptions,
        scrollback: usize,
        saved: Option<(&str, u64)>,
    ) -> Result<Self, TerminalSessionError> {
        // WSL hooks need the guest relay, which is not ported.
        let wsl = desktop::is_wsl(&opts);
        let hooks = if wsl { None } else { hooks::prepare(&mut opts) };
        if let Some(result) = desktop::open(&mut opts, scrollback, saved, hooks.as_ref()) {
            return result;
        }
        let cwd = opts.cwd.clone();
        let mut session = Self::spawn_in_process(opts, scrollback)?;
        if let Some(hooks) = &hooks {
            hooks.bind(&mut session);
        }
        session.initial_cwd = Some(cwd);
        desktop::warn_once(&session);
        Ok(session)
    }
    pub fn in_process_shell(
        cwd: &std::path::Path,
        scrollback: usize,
    ) -> Result<Self, TerminalSessionError> {
        let request = ShellRequest {
            cwd: Some(cwd.into()),
            ..Default::default()
        };
        let env = PtyEnvOptions {
            inherited: std::env::vars_os()
                .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                .collect(),
            ..Default::default()
        };
        let (opts, _) = PtyOptions::from_shell(&request, &env, 120, 36)?;
        Self::spawn_in_process(opts, scrollback)
    }
    fn spawn_in_process(opts: PtyOptions, scrollback: usize) -> Result<Self, TerminalSessionError> {
        let mut session = Self::headless(opts.cols as usize, opts.rows as usize, scrollback);
        session.start_pty(&opts)?;
        Ok(session)
    }
    /// Runs `opts` in this process, feeding this session's grid.
    pub(super) fn start_pty(&mut self, opts: &PtyOptions) -> Result<(), TerminalSessionError> {
        let handle = shared_runtime()?;
        let _guard = handle.enter();
        let session = self;
        let (write_tx, mut write_rx) = tokio_mpsc::unbounded_channel::<Vec<u8>>();
        let (resize_tx, mut resize_rx) = tokio_mpsc::unbounded_channel::<(u16, u16)>();
        session.write_tx = Some(write_tx.clone());
        session.resize_tx = Some(Resize::Local(resize_tx));

        // Parse PTY bytes directly on the reader thread to eliminate cross-thread channel hops.
        let term = Arc::clone(&session.term);
        let event_proxy = session.event_proxy.clone();
        let metadata = Arc::clone(&session.metadata);
        let status = Arc::clone(&session.status);
        let eof_status = Arc::clone(&session.status);
        let image_state = Arc::clone(&session.image_state);
        let bytes_received = Arc::clone(&session.bytes_received);
        let exited = Arc::clone(&session.exited);
        let notify_pending = Arc::clone(&session.notify_pending);
        let mut notify_tx = session.notify_tx.clone();
        let mut eof_notify_tx = session.notify_tx.clone();
        let eof_notify_pending = Arc::clone(&session.notify_pending);
        let reply_tx = write_tx;
        let mut local_parser: Processor = Processor::new();
        let mut local_osc = OscScanner::new();
        let mut local_img = InlineImageScanner::default();
        let mut events = Vec::new();
        let mut img_cmds = Vec::new();

        let pty = orca_pty::spawn_with_sink(
            opts,
            move |chunk| {
                // Scan OSC and inline image metadata outside the Term lock so UI paints never wait.
                local_osc.scan(chunk, &mut events);
                local_img.scan(chunk, &mut img_cmds);
                let (replies, cursor_pt) = {
                    let mut term_guard = term.lock();
                    local_parser.advance(&mut *term_guard, chunk);
                    let pt = if !img_cmds.is_empty() {
                        Some(term_guard.grid().cursor.point)
                    } else {
                        None
                    };
                    (event_proxy.take_replies(), pt)
                };
                bytes_received.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                if !events.is_empty() {
                    apply_osc_events(&mut events, &metadata, &status);
                }
                if !img_cmds.is_empty() {
                    let anchor = cursor_pt.unwrap_or_else(|| Point::new(Line(0), Column(0)));
                    if let Ok(mut imgs) = image_state.lock() {
                        imgs.apply_commands(std::mem::take(&mut img_cmds), anchor);
                    } else {
                        img_cmds.clear();
                    }
                }
                if !replies.is_empty() {
                    let _ = reply_tx.send(replies);
                }
                // Only send one wakeup until the UI consumes it.
                if !notify_pending.swap(true, Ordering::Relaxed) {
                    let _ = notify_tx.try_send(());
                }
                true
            },
            move || {
                exited.store(true, Ordering::Release);
                let (cleared, sink) = if let Ok(mut cell) = eof_status.lock() {
                    let mut upd = cell.machine.clear();
                    upd.cleared = true;
                    (Some(upd), cell.sink.clone())
                } else {
                    (None, None)
                };
                if let (Some(upd), Some(sink)) = (cleared, sink) {
                    sink(upd);
                }
                if !eof_notify_pending.swap(true, Ordering::Relaxed) {
                    let _ = eof_notify_tx.try_send(());
                }
            },
        )?;
        session.pty = Some(Arc::clone(&pty));

        // Writer task: drains user input and VT reply bytes without blocking GPUI.
        let pty_writer = Arc::clone(&pty);
        handle.spawn(async move {
            while let Some(bytes) = write_rx.recv().await {
                if pty_writer.write(bytes).await.is_err() {
                    break;
                }
            }
        });

        // Resize task: coalesces bursts of window resize events to the latest size.
        let pty_resizer = Arc::clone(&pty);
        handle.spawn(async move {
            while let Some(mut size) = resize_rx.recv().await {
                while let Ok(newer) = resize_rx.try_recv() {
                    size = newer;
                }
                if pty_resizer.resize_async(size.0, size.1).await.is_err() {
                    break;
                }
            }
        });

        Ok(())
    }
}
