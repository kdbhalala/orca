use std::collections::HashSet;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;

use crate::search::binary::{BundledRipgrepEnv, bundled_ripgrep_command};
use crate::search::diagnostics::RipgrepSearchDiagnostics;
use crate::search::globs::{
    RgOutputMode, build_exclude_path_prefixes, build_rg_args, build_rg_args_for_quick_open,
    normalize_quick_open_rg_line, should_exclude_quick_open_rel_path,
    should_include_quick_open_path,
};
use crate::search::parser::{
    IngestVerdict, RipgrepFilenameDecoder, SearchAccumulator, finalize, ingest_rg_json_line,
};
use crate::search::types::{
    CancelToken, DEFAULT_SEARCH_MAX_RESULTS, FILE_INVENTORY_MAX_BYTES,
    FILE_INVENTORY_MAX_PATH_BYTES, QUICK_OPEN_TIMEOUT_MS, QuickOpenListOptions,
    SEARCH_SUBPROCESS_MAX_LINE_BYTES, SEARCH_TIMEOUT_MS, SearchError, SearchOptions, SearchResult,
};

const READ_BUF_SIZE: usize = 64 * 1024;
const STDERR_CHUNK_SIZE: usize = 4096;

fn is_transient_spawn_error(err: &std::io::Error) -> bool {
    matches!(err.raw_os_error(), Some(raw) if is_transient_raw_errno(raw))
}

#[cfg(unix)]
fn is_transient_raw_errno(raw: i32) -> bool {
    // EAGAIN, EMFILE, ENFILE, ENOMEM, ETXTBSY across Unix platforms.
    matches!(raw, 11 | 12 | 23 | 24 | 26 | 35)
}

#[cfg(windows)]
fn is_transient_raw_errno(_raw: i32) -> bool {
    false
}

#[cfg(not(any(unix, windows)))]
fn is_transient_raw_errno(_raw: i32) -> bool {
    false
}

fn exit_signal(status: &std::process::ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status.signal()
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        None
    }
}

async fn is_cwd_usable(cwd: &Path) -> bool {
    match tokio::fs::metadata(cwd).await {
        Ok(meta) => meta.is_dir(),
        Err(_) => false,
    }
}

async fn classify_spawn_error(err: std::io::Error, cwd: &Path) -> SearchError {
    if is_transient_spawn_error(&err) {
        let code = err
            .raw_os_error()
            .map(|c| c.to_string())
            .unwrap_or_else(|| err.kind().to_string());
        return SearchError::LaunchFailure(code);
    }
    if err.kind() == std::io::ErrorKind::NotFound {
        return if is_cwd_usable(cwd).await {
            SearchError::Unavailable
        } else {
            SearchError::MissingCwd(cwd.to_string_lossy().into_owned())
        };
    }
    if !is_cwd_usable(cwd).await {
        return SearchError::MissingCwd(cwd.to_string_lossy().into_owned());
    }
    SearchError::Io(err)
}

fn serialized_json_string_bytes(s: &str) -> usize {
    serde_json::to_vec(s)
        .map(|v| v.len())
        .unwrap_or(s.len() + 2)
}

/// Runs a text search using Orca's bundled `rg` (or PATH `rg` in unpackaged dev builds).
pub async fn run_text_search(
    options: &SearchOptions,
    cancel: Option<&CancelToken>,
) -> Result<SearchResult, SearchError> {
    let rg = bundled_ripgrep_command(false, &BundledRipgrepEnv::current_dev());
    run_text_search_with_rg(&rg, options, &options.root_path, cancel).await
}

/// Runs a streaming `rg --json` text search with an explicit `rg` executable path.
/// TODO(T05): route child spawning and process-tree teardown through orca-core process host.
pub async fn run_text_search_with_rg(
    rg_path: &Path,
    options: &SearchOptions,
    result_root_path: &str,
    cancel: Option<&CancelToken>,
) -> Result<SearchResult, SearchError> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(SearchError::Cancelled);
    }

    let max_results = options
        .max_results
        .unwrap_or(DEFAULT_SEARCH_MAX_RESULTS)
        .clamp(1, DEFAULT_SEARCH_MAX_RESULTS);
    let root = Path::new(&options.root_path);
    let rg_args = build_rg_args(&options.query, ".", options);

    let mut cmd = Command::new(rg_path);
    cmd.args(&rg_args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => return Err(classify_spawn_error(err, root).await),
    };

    let stdout = child.stdout.take().ok_or_else(|| {
        SearchError::Io(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "missing stdout pipe",
        ))
    })?;
    let mut stderr = child.stderr.take();

    let mut reader = BufReader::with_capacity(READ_BUF_SIZE, stdout);
    let mut line_buf = Vec::with_capacity(4096);
    let mut stderr_buf = [0u8; STDERR_CHUNK_SIZE];
    let mut acc = SearchAccumulator::new();
    let mut diagnostics = RipgrepSearchDiagnostics::for_host(false);
    let mut hit_limit_or_timeout = false;
    let mut stderr_done = stderr.is_none();
    let mut discarding_oversized_line = false;

    let deadline = tokio::time::sleep(Duration::from_millis(SEARCH_TIMEOUT_MS));
    tokio::pin!(deadline);

    loop {
        let remaining = SEARCH_SUBPROCESS_MAX_LINE_BYTES + 1 - line_buf.len();
        let mut chunk = (&mut reader).take(remaining as u64);
        tokio::select! {
            _ = async {
                match cancel {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err(SearchError::Cancelled);
            }
            _ = &mut deadline => {
                acc.truncated = true;
                hit_limit_or_timeout = true;
                let _ = child.start_kill();
                break;
            }
            res = chunk.read_until(b'\n', &mut line_buf) => {
                match res {
                    Ok(0) => {
                        if !discarding_oversized_line && !line_buf.is_empty() {
                            let _ = ingest_rg_json_line(&line_buf, result_root_path, &mut acc, max_results);
                            line_buf.clear();
                        }
                        break;
                    }
                    Ok(_) => {
                        let ended_with_nl = line_buf.ends_with(b"\n");
                        if ended_with_nl {
                            line_buf.pop();
                        }
                        if discarding_oversized_line {
                            line_buf.clear();
                            if ended_with_nl {
                                discarding_oversized_line = false;
                            }
                            continue;
                        }
                        if line_buf.len() > SEARCH_SUBPROCESS_MAX_LINE_BYTES {
                            acc.truncated = true;
                            line_buf.clear();
                            if !ended_with_nl {
                                discarding_oversized_line = true;
                            }
                            continue;
                        }
                        let verdict = ingest_rg_json_line(&line_buf, result_root_path, &mut acc, max_results);
                        line_buf.clear();
                        if verdict == IngestVerdict::Stop || acc.total_matches >= max_results {
                            acc.truncated = true;
                            hit_limit_or_timeout = true;
                            let _ = child.start_kill();
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = child.start_kill();
                        let _ = child.wait().await;
                        return Err(SearchError::Io(err));
                    }
                }
            }
            res = async {
                match stderr.as_mut() {
                    Some(s) => s.read(&mut stderr_buf).await,
                    None => std::future::pending().await,
                }
            }, if !stderr_done => {
                match res {
                    Ok(0) | Err(_) => {
                        stderr_done = true;
                    }
                    Ok(n) => {
                        diagnostics.append(&stderr_buf[..n]);
                    }
                }
            }
        }
    }

    // Drain any remaining stderr when rg exited on error so diagnostics match TS behavior.
    if !hit_limit_or_timeout
        && !stderr_done
        && let Some(s) = stderr.as_mut()
    {
        while let Ok(n) = s.read(&mut stderr_buf).await {
            if n == 0 {
                break;
            }
            diagnostics.append(&stderr_buf[..n]);
        }
    }

    let status = child.wait().await?;
    if hit_limit_or_timeout {
        return Ok(finalize(acc));
    }
    if let Some(err) = diagnostics.failure(
        status.code(),
        exit_signal(&status),
        acc.total_matches,
        &mut acc.truncated,
    ) {
        return Err(err);
    }
    Ok(finalize(acc))
}

/// Lists quick-open files using Orca's bundled `rg` (or PATH `rg` in unpackaged dev builds).
pub async fn list_quick_open_files(
    options: &QuickOpenListOptions,
    cancel: Option<&CancelToken>,
) -> Result<Vec<String>, SearchError> {
    let rg = bundled_ripgrep_command(false, &BundledRipgrepEnv::current_dev());
    list_quick_open_files_with_rg(&rg, options, cancel).await
}

/// Runs streaming `rg --files --null` passes with caps, blocklist pruning, and cancellation.
/// TODO(T05): route child spawning and process-tree teardown through orca-core process host.
pub async fn list_quick_open_files_with_rg(
    rg_path: &Path,
    options: &QuickOpenListOptions,
    cancel: Option<&CancelToken>,
) -> Result<Vec<String>, SearchError> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(SearchError::Cancelled);
    }

    let root_str = options.root_path.to_string_lossy();
    let exclude_prefixes = build_exclude_path_prefixes(&root_str, &options.exclude_paths);
    let rg_args = build_rg_args_for_quick_open(
        ".",
        &exclude_prefixes,
        options.follow_symlinks,
        cfg!(windows),
    );

    let mut files = HashSet::new();
    let mut ordered = Vec::new();
    let mut serialized_bytes = 2usize; // "[]"
    let mut retained_bytes = 0usize;
    let enforce_inventory_budget =
        options.max_results.is_none() && options.max_serialized_bytes.is_none();

    let passes: Vec<&[String]> = match options.include_ignored {
        Some(false) => vec![&rg_args.primary],
        Some(true) => vec![&rg_args.ignored_pass],
        None => vec![&rg_args.primary, &rg_args.ignored_pass],
    };

    for args in passes {
        if let Some(max_res) = options.max_results
            && ordered.len() >= max_res
        {
            break;
        }
        if let Some(max_bytes) = options.max_serialized_bytes
            && serialized_bytes >= max_bytes
        {
            break;
        }
        run_quick_open_pass(
            rg_path,
            args,
            &options.root_path,
            &exclude_prefixes,
            options.max_results,
            options.max_serialized_bytes,
            enforce_inventory_budget,
            &mut files,
            &mut ordered,
            &mut serialized_bytes,
            &mut retained_bytes,
            cancel,
        )
        .await?;
    }

    Ok(ordered)
}

#[allow(clippy::too_many_arguments)]
async fn run_quick_open_pass(
    rg_path: &Path,
    args: &[String],
    root_path: &Path,
    exclude_prefixes: &[String],
    max_results: Option<usize>,
    max_serialized_bytes: Option<usize>,
    enforce_inventory_budget: bool,
    files: &mut HashSet<String>,
    ordered: &mut Vec<String>,
    serialized_bytes: &mut usize,
    retained_bytes: &mut usize,
    cancel: Option<&CancelToken>,
) -> Result<(), SearchError> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(SearchError::Cancelled);
    }

    let mut cmd = Command::new(rg_path);
    cmd.args(args)
        .current_dir(root_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);

    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => return Err(classify_spawn_error(err, root_path).await),
    };

    let mut stdout = child.stdout.take().ok_or_else(|| {
        SearchError::Io(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "missing stdout pipe",
        ))
    })?;

    let mut decoder = RipgrepFilenameDecoder::new(false);
    let mut read_buf = vec![0u8; READ_BUF_SIZE];
    let mut parseable_path_count = 0usize;
    let mut stopped_at_cap = false;

    let deadline = tokio::time::sleep(Duration::from_millis(QUICK_OPEN_TIMEOUT_MS));
    tokio::pin!(deadline);

    let mut accept_name = |raw_name: String| -> Result<bool, SearchError> {
        let Some(rel_path) = normalize_quick_open_rg_line(&raw_name, RgOutputMode::CwdRelative)
        else {
            return Ok(false);
        };
        parseable_path_count += 1;
        if !should_include_quick_open_path(&rel_path)
            || should_exclude_quick_open_rel_path(&rel_path, exclude_prefixes)
        {
            return Ok(false);
        }
        if files.contains(&rel_path) {
            return Ok(false);
        }
        if let Some(max_res) = max_results
            && ordered.len() >= max_res
        {
            return Ok(true);
        }
        let next_ser = serialized_json_string_bytes(&rel_path) + usize::from(!ordered.is_empty());
        if let Some(max_bytes) = max_serialized_bytes
            && *serialized_bytes + next_ser > max_bytes
        {
            return Ok(true);
        }
        if enforce_inventory_budget {
            let retained = rel_path.len() * 2 + 64;
            if rel_path.len() > FILE_INVENTORY_MAX_PATH_BYTES
                || *retained_bytes + retained > FILE_INVENTORY_MAX_BYTES
                || *serialized_bytes + next_ser > FILE_INVENTORY_MAX_BYTES
            {
                return Err(SearchError::InventoryCapacity);
            }
            *retained_bytes += retained;
        }
        *serialized_bytes += next_ser;
        files.insert(rel_path.clone());
        ordered.push(rel_path);
        Ok(max_results.is_some_and(|max_res| ordered.len() >= max_res))
    };

    loop {
        tokio::select! {
            _ = async {
                match cancel {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err(SearchError::Cancelled);
            }
            _ = &mut deadline => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err(SearchError::Timeout);
            }
            res = stdout.read(&mut read_buf) => {
                match res {
                    Ok(0) => {
                        if let Some(last) = decoder.finish()?
                            && accept_name(last)?
                        {
                            stopped_at_cap = true;
                        }
                        break;
                    }
                    Ok(n) => {
                        let names = match decoder.decode(&read_buf[..n]) {
                            Ok(list) => list,
                            Err(err) => {
                                let _ = child.start_kill();
                                let _ = child.wait().await;
                                return Err(err);
                            }
                        };
                        for name in names {
                            match accept_name(name) {
                                Ok(true) => {
                                    stopped_at_cap = true;
                                    let _ = child.start_kill();
                                    break;
                                }
                                Ok(false) => {}
                                Err(err) => {
                                    let _ = child.start_kill();
                                    let _ = child.wait().await;
                                    return Err(err);
                                }
                            }
                        }
                        if stopped_at_cap {
                            break;
                        }
                    }
                    Err(err) => {
                        let _ = child.start_kill();
                        let _ = child.wait().await;
                        return Err(SearchError::Io(err));
                    }
                }
            }
        }
    }

    let status = child.wait().await?;
    if stopped_at_cap {
        return Ok(());
    }
    if let Some(sig) = exit_signal(&status) {
        return Err(SearchError::KilledBySignal(sig));
    }
    match status.code() {
        Some(0 | 1) => Ok(()),
        Some(2) if parseable_path_count > 0 => Ok(()),
        Some(c) => Err(SearchError::ExitCode(c)),
        None => Err(SearchError::Unavailable),
    }
}
