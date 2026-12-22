use super::*;

#[test]
fn selection_and_scrollback_work_on_headless_session() {
    let session = TerminalSession::headless(20, 4, 1_000);
    for i in 0..10 {
        session.feed_bytes(format!("line {i}\r\n").as_bytes());
    }
    let bottom = session.visible_text();
    assert!(bottom.contains("line 9"));

    session.scroll_display(Scroll::Delta(4));
    let scrolled = session.visible_text();
    assert!(scrolled.contains("line 3"));

    session.scroll_to_bottom();
    // Select "line" on bottom row index 2.
    let p_start = session.viewport_to_point(2, 0);
    let p_end = session.viewport_to_point(2, 3);
    session.start_selection(SelectionType::Simple, p_start, Side::Left);
    session.update_selection(p_end, Side::Right);
    assert_eq!(session.selection_text().as_deref(), Some("line"));

    // Semantic (double-click) selects whole word.
    let p_word = session.viewport_to_point(2, 1);
    session.start_selection(SelectionType::Semantic, p_word, Side::Left);
    assert_eq!(session.selection_text().as_deref(), Some("line"));

    // Lines (triple-click) selects whole line.
    session.start_selection(SelectionType::Lines, p_word, Side::Left);
    assert_eq!(session.selection_text().as_deref(), Some("line 9\n"));
}

#[test]
fn osc_title_and_cwd_are_captured() {
    let session = TerminalSession::headless(40, 6, 1_000);
    session.feed_bytes(b"\x1b]2;demo-shell\x07\x1b]7;file://localhost/tmp/work\x07ready");
    assert_eq!(session.title().as_deref(), Some("demo-shell"));
    assert_eq!(session.cwd().as_deref(), Some("/tmp/work"));
}

#[test]
fn inline_images_decode_cache_and_delete_without_polluting_grid() {
    let session = TerminalSession::headless(40, 10, 1_000);
    // Sixel 4x6 green bar + Kitty RGBA 2x2 red square (id=9).
    session.feed_bytes(
        b"img:\r\n\x1bP0;1q\"1;1;4;6#1;2;0;100;0!4~\x1b\\\r\n\
              \x1b_Ga=T,f=32,s=2,v=2,i=9;/wAA//8AAP//AAD//wAA/w==\x1b\\done",
    );
    let placements = session.image_placements();
    assert_eq!(placements.len(), 2);
    let stats = session.image_cache_stats();
    assert_eq!(stats.entries, 2);
    assert_eq!(stats.total_bytes, 4 * 6 * 4 + 2 * 2 * 4);
    assert!(session.visible_text().contains("img:"));
    assert!(session.visible_text().contains("done"));
    assert!(!session.visible_text().contains("Ga=T"));

    // Delete Kitty image id=9.
    session.feed_bytes(b"\x1b_Ga=d,d=i,i=9\x1b\\");
    assert_eq!(session.image_placements().len(), 1);
    assert_eq!(session.image_cache_stats().entries, 1);

    // Delete all.
    session.feed_bytes(b"\x1b_Ga=d,d=a\x1b\\");
    assert_eq!(session.image_placements().len(), 0);
    assert_eq!(session.image_cache_stats().entries, 0);
}

#[cfg(unix)]
#[test]
fn spawn_program_passes_effective_path_for_script_interpreters() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("tempdir");
    let interp_dir = dir.path().join("only-on-effective-path");
    std::fs::create_dir(&interp_dir).expect("mkdir");
    let interp = interp_dir.join("orca-test-interp");
    std::fs::write(&interp, "#!/bin/sh\necho INTERP_OK:$1\n").expect("write interp");
    std::fs::set_permissions(&interp, std::fs::Permissions::from_mode(0o755))
        .expect("chmod interp");

    let script = dir.path().join("fake-agent");
    std::fs::write(&script, "#!/usr/bin/env orca-test-interp\n").expect("write agent");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod agent");

    let mut env_opts = PtyEnvOptions::default();
    let eff = orca_os::process::merge_paths(
        Some(interp_dir.as_os_str()),
        std::env::var_os("PATH").as_deref(),
    )
    .expect("merged path");
    env_opts
        .inherited
        .insert("PATH".to_owned(), eff.to_string_lossy().into_owned());
    let env = orca_pty::build_pty_env(&env_opts);
    let opts = PtyOptions {
        shell_path: script.to_string_lossy().into_owned(),
        shell_args: Vec::new(),
        cwd: dir.path().to_path_buf(),
        env,
        cols: 80,
        rows: 24,
    };
    let session = TerminalSession::spawn_pty(opts, 1_000).expect("spawn agent");
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    while !session.visible_text().contains("INTERP_OK:") && Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        session.visible_text().contains("INTERP_OK:"),
        "agent failed to find interpreter on effective PATH: {}",
        session.visible_text()
    );
    session.terminate();
}
