//! Unit and integration tests for `orca-keymap`: JSONC/BOM parser, Electron schema,
//! platform mapping, shortcut chips, layouts/dead keys, menus, throttling, and latency.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use gpui::{Keystroke, Modifiers};
use orca_keymap::{
    AppMenuConfig, DetectedLayoutCategory, DiagnosticCode, DiagnosticSeverity,
    EffectiveMacOptionAsAlt, InputSourceOverride, KeyCharacters, KeybindingContext,
    KeybindingDispatcher, KeybindingInput, KeybindingMatchOptions, KeybindingReadOptions,
    KeyboardLayoutSnapshot, MacOptionAsAltSetting, MenuRebuildScheduler, Platform, ReasonCode,
    TerminalShortcutPolicy, binding_to_gpui_keystroke, build_app_menus, classify_input_source_id,
    detect_option_as_alt_from_snapshot, effective_mac_option_as_alt, format_keybinding,
    format_keybinding_list, install_menu_dead_key_guard, is_keybinding_action_id,
    keybinding_matches_input, parse_keybinding_str, read_current_keyboard_layout,
    read_keybinding_file, strip_jsonc, strip_utf8_bom, user_keybindings_path,
};

#[test]
fn bom_comments_and_trailing_commas_parse_cleanly() {
    let raw = "\u{FEFF}{\n\
        // User overrides with JSONC comments and trailing commas\n\
        \"version\": 1,\n\
        /* block comment\n\
           spanning lines */\n\
        \"keybindings\": {\n\
            \"worktree.palette\": \"Mod+J\", // comment after string\n\
            \"app.settings\": \"Mod+,\",\n\
            \"zoom.in\": \"Mod++\",\n\
            \"terminal.clear\": \"Ctrl+Shift+K\",\n\
            \"tab.newAgent.claude\": [\"Mod+Alt+C\"],\n\
            \"plugin:acme.tools/run-lint\": \"Mod+Shift+L\",\n\
            \"workspace.selectByIndex\": \"Mod+5\",\n\
        },\n\
        \"platforms\": {\n\
            \"darwin\": {\n\
                \"tab.close\": [\"Mod+W\",],\n\
            },\n\
            \"linux\": {\n\
                \"tab.close\": null,\n\
            },\n\
            \"win32\": {\n\
                \"tab.close\": false,\n\
            },\n\
        },\n\
    }";

    let mac = parse_keybinding_str(raw, Platform::Darwin, &KeybindingReadOptions::default());
    assert!(
        mac.diagnostics.is_empty(),
        "diagnostics: {:?}",
        mac.diagnostics
    );
    assert_eq!(
        mac.overrides.get("worktree.palette"),
        Some(&vec!["Mod+J".to_owned()])
    );
    assert_eq!(
        mac.overrides.get("app.settings"),
        Some(&vec!["Mod+Comma".to_owned()])
    );
    assert_eq!(
        mac.overrides.get("zoom.in"),
        Some(&vec!["Mod+Plus".to_owned()])
    );
    assert_eq!(
        mac.overrides.get("workspace.selectByIndex"),
        Some(&vec!["Mod+1".to_owned()])
    );
    assert_eq!(
        mac.overrides.get("tab.newAgent.claude"),
        Some(&vec!["Mod+Alt+C".to_owned()])
    );
    assert_eq!(
        mac.overrides.get("plugin:acme.tools/run-lint"),
        Some(&vec!["Mod+Shift+L".to_owned()])
    );
    assert_eq!(
        mac.overrides.get("tab.close"),
        Some(&vec!["Mod+W".to_owned()])
    );

    let linux = parse_keybinding_str(raw, Platform::Linux, &KeybindingReadOptions::default());
    assert_eq!(linux.overrides.get("tab.close"), Some(&Vec::new()));

    let win = parse_keybinding_str(raw, Platform::Win32, &KeybindingReadOptions::default());
    assert_eq!(win.overrides.get("tab.close"), Some(&Vec::new()));

    assert_eq!(strip_utf8_bom("\u{FEFF}{}"), "{}");
    let preserved = strip_jsonc(r#"{"url": "https://example.com/*not-a-comment*/"}"#).unwrap();
    assert_eq!(
        preserved,
        r#"{"url": "https://example.com/*not-a-comment*/"}"#
    );
}

#[test]
fn invalid_entries_and_malformed_jsonc_report_clear_diagnostics_without_panicking() {
    let dir = tempfile::tempdir().unwrap();
    let path = user_keybindings_path(dir.path());
    assert!(path.ends_with(".orca/keybindings.json"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();

    // Unterminated block comment.
    std::fs::write(&path, "{ /* oops").unwrap();
    let snap = read_keybinding_file(&path, Platform::Darwin, &KeybindingReadOptions::default());
    assert_eq!(snap.diagnostics.len(), 1);
    assert_eq!(snap.diagnostics[0].code, DiagnosticCode::ReadFailed);
    assert!(
        snap.diagnostics[0]
            .message
            .contains("unterminated block comment")
    );

    // Non-object root.
    let arr = parse_keybinding_str(
        "[1, 2, 3]",
        Platform::Linux,
        &KeybindingReadOptions::default(),
    );
    assert_eq!(
        arr.diagnostics[0].reason_code,
        Some(ReasonCode::FileNotObject)
    );

    // Mixed invalid entries, unknown action, unknown platform, missing modifier, mixed modifiers.
    let bad = r#"{
        "version": 1,
        "keybindings": {
            "not.real": "Mod+X",
            "worktree.quickOpen": "P",
            "worktree.palette": "Mod+Ctrl+K",
            "tab.newTerminal": 123,
            "workspace.create": ["Mod+N"]
        },
        "platforms": {
            "freebsd": { "tab.close": "Mod+W" }
        }
    }"#;
    let snap = parse_keybinding_str(bad, Platform::Darwin, &KeybindingReadOptions::default());
    assert!(
        snap.diagnostics
            .iter()
            .any(|d| d.code == DiagnosticCode::UnknownAction
                && d.severity == DiagnosticSeverity::Warning)
    );
    assert!(
        snap.diagnostics
            .iter()
            .any(|d| d.code == DiagnosticCode::UnknownPlatform
                && d.severity == DiagnosticSeverity::Warning)
    );
    assert!(
        snap.diagnostics
            .iter()
            .any(|d| d.action_id.as_deref() == Some("worktree.quickOpen")
                && d.reason_code == Some(ReasonCode::ModifierRequired))
    );
    assert!(
        snap.diagnostics
            .iter()
            .any(|d| d.action_id.as_deref() == Some("worktree.palette")
                && d.reason_code == Some(ReasonCode::MixedModifiers))
    );
    assert!(
        snap.diagnostics
            .iter()
            .any(|d| d.action_id.as_deref() == Some("tab.newTerminal")
                && d.reason_code == Some(ReasonCode::InvalidBindingValue))
    );
    // Valid sibling entry still loads.
    assert_eq!(
        snap.overrides.get("workspace.create"),
        Some(&vec!["Mod+N".to_owned()])
    );

    // Conflicting user overrides are rejected with diagnostic.
    let conflict = r#"{
        "version": 1,
        "keybindings": {
            "worktree.quickOpen": "Mod+K"
        }
    }"#;
    let snap = parse_keybinding_str(
        conflict,
        Platform::Darwin,
        &KeybindingReadOptions::default(),
    );
    assert!(
        snap.diagnostics
            .iter()
            .any(|d| d.code == DiagnosticCode::ConflictingOverrides)
    );
    assert!(!snap.overrides.contains_key("worktree.quickOpen"));

    // Action validator accepts valid plugin/agent IDs and rejects bogus ones.
    assert!(is_keybinding_action_id("tab.newAgent.codex"));
    assert!(is_keybinding_action_id("plugin:orca-labs.demo/open.panel"));
    assert!(!is_keybinding_action_id("plugin:BadUpper/open"));
    assert!(!is_keybinding_action_id("tab.newAgent.nonexistent"));
}

#[test]
fn platform_mapping_and_shortcut_chip_formatting() {
    assert_eq!(
        binding_to_gpui_keystroke("Mod+Shift+BracketRight", Platform::Darwin).as_deref(),
        Some("shift-cmd-]")
    );
    assert_eq!(
        binding_to_gpui_keystroke("Mod+Shift+BracketRight", Platform::Linux).as_deref(),
        Some("ctrl-shift-]")
    );
    assert_eq!(
        binding_to_gpui_keystroke("Mod+Shift+BracketRight", Platform::Win32).as_deref(),
        Some("ctrl-shift-]")
    );

    assert_eq!(
        format_keybinding("Mod+Shift+P", Platform::Darwin),
        vec!["⌘", "⇧", "P"]
    );
    assert_eq!(
        format_keybinding("Mod+Shift+P", Platform::Linux),
        vec!["Ctrl", "Shift", "P"]
    );
    assert_eq!(
        format_keybinding("Mod+Shift+P", Platform::Win32),
        vec!["Ctrl", "Shift", "P"]
    );
    assert_eq!(
        format_keybinding("Mod+Backspace", Platform::Darwin),
        vec!["⌘", "⌫"]
    );
    assert_eq!(
        format_keybinding("Cmd+K", Platform::Win32),
        vec!["Win", "K"]
    );
    assert_eq!(
        format_keybinding("Cmd+K", Platform::Linux),
        vec!["Super", "K"]
    );
    assert_eq!(
        format_keybinding_list(&["Mod+Shift+P".to_owned()], Platform::Darwin),
        "⌘⇧P"
    );
    assert_eq!(
        format_keybinding_list(&["Mod+Shift+P".to_owned()], Platform::Linux),
        "Ctrl+Shift+P"
    );
}

fn make_snapshot(id: Option<&str>, entries: &[(&str, &str)]) -> KeyboardLayoutSnapshot {
    let mut key_characters = BTreeMap::new();
    for &(code, ch) in entries {
        key_characters.insert(
            code.to_owned(),
            KeyCharacters {
                unmodified: Some(ch.to_owned()),
                shifted: None,
            },
        );
    }
    KeyboardLayoutSnapshot {
        input_source_id: id.map(str::to_owned),
        layout_source_id: id.map(str::to_owned),
        key_characters,
    }
}

#[test]
fn keyboard_layout_detection_and_dead_keys_for_international_layouts() {
    assert_eq!(
        classify_input_source_id(Some("com.apple.keylayout.US")),
        InputSourceOverride::Meta
    );
    assert_eq!(
        classify_input_source_id(Some("com.apple.keylayout.ABC")),
        InputSourceOverride::Meta
    );
    assert_eq!(
        classify_input_source_id(Some("com.apple.keylayout.USInternational-PC")),
        InputSourceOverride::Compose
    );
    assert_eq!(
        classify_input_source_id(Some("com.apple.keylayout.German")),
        InputSourceOverride::Compose
    );
    assert_eq!(
        classify_input_source_id(Some("com.apple.keylayout.French")),
        InputSourceOverride::Compose
    );

    let us_snap = make_snapshot(
        Some("com.apple.keylayout.US"),
        &[
            ("KeyQ", "q"),
            ("KeyW", "w"),
            ("KeyA", "a"),
            ("KeyZ", "z"),
            ("Semicolon", ";"),
            ("Quote", "'"),
            ("Backquote", "`"),
            ("BracketLeft", "["),
            ("BracketRight", "]"),
        ],
    );
    assert_eq!(
        detect_option_as_alt_from_snapshot(&us_snap),
        DetectedLayoutCategory::Us
    );
    assert_eq!(
        effective_mac_option_as_alt(MacOptionAsAltSetting::Auto, DetectedLayoutCategory::Us),
        EffectiveMacOptionAsAlt::True
    );

    // US International shares US base fingerprint, but input source ID forces composition.
    let us_intl = make_snapshot(
        Some("com.apple.keylayout.USInternational-PC"),
        &[
            ("KeyQ", "q"),
            ("KeyW", "w"),
            ("KeyA", "a"),
            ("KeyZ", "z"),
            ("Semicolon", ";"),
            ("Quote", "'"),
            ("Backquote", "`"),
            ("BracketLeft", "["),
            ("BracketRight", "]"),
        ],
    );
    assert_eq!(
        detect_option_as_alt_from_snapshot(&us_intl),
        DetectedLayoutCategory::NonUs
    );
    assert_eq!(
        effective_mac_option_as_alt(MacOptionAsAltSetting::Auto, DetectedLayoutCategory::NonUs),
        EffectiveMacOptionAsAlt::False
    );

    // German QWERTZ and French AZERTY are detected as NonUs.
    let de_snap = make_snapshot(
        Some("com.apple.keylayout.German"),
        &[("KeyZ", "y"), ("BracketLeft", "ü"), ("BracketRight", "+")],
    );
    let fr_snap = make_snapshot(
        Some("com.apple.keylayout.French"),
        &[("KeyQ", "a"), ("KeyW", "z"), ("KeyA", "q"), ("KeyZ", "w")],
    );
    assert_eq!(
        detect_option_as_alt_from_snapshot(&de_snap),
        DetectedLayoutCategory::NonUs
    );
    assert_eq!(
        detect_option_as_alt_from_snapshot(&fr_snap),
        DetectedLayoutCategory::NonUs
    );

    // Dead key falls back to physical code.
    let dead_bracket = KeybindingInput {
        key: "Dead".to_owned(),
        code: Some("BracketLeft".to_owned()),
        meta: true,
        shift: true,
        ..Default::default()
    };
    assert!(keybinding_matches_input(
        "Mod+Shift+BracketLeft",
        &dead_bracket,
        Platform::Darwin
    ));

    // macOS Option+A reports `å`; physical fallback matches Mod+Alt+A.
    let mac_opt_a = KeybindingInput {
        key: "å".to_owned(),
        code: Some("KeyA".to_owned()),
        meta: true,
        alt: true,
        ..Default::default()
    };
    assert!(keybinding_matches_input(
        "Mod+Alt+A",
        &mac_opt_a,
        Platform::Darwin
    ));

    // Non-Latin Cyrillic falls back on Linux/Windows but not macOS.
    let cyrillic = KeybindingInput {
        key: "с".to_owned(),
        code: Some("KeyC".to_owned()),
        control: true,
        ..Default::default()
    };
    assert!(keybinding_matches_input(
        "Mod+C",
        &cyrillic,
        Platform::Linux
    ));
    assert!(!keybinding_matches_input(
        "Ctrl+C",
        &cyrillic,
        Platform::Darwin
    ));

    // AltGr on Windows/Linux must not fire Ctrl+Alt punctuation shortcuts.
    let altgr_bracket = KeybindingInput {
        key: "[".to_owned(),
        code: Some("Digit8".to_owned()),
        control: true,
        alt: true,
        alt_graph: Some(true),
        ..Default::default()
    };
    assert!(!keybinding_matches_input(
        "Mod+Alt+BracketLeft",
        &altgr_bracket,
        Platform::Win32
    ));

    // German `+` without Shift matches `Mod+Shift+Plus`.
    let de_plus = KeybindingInput {
        key: "+".to_owned(),
        code: Some("BracketRight".to_owned()),
        control: true,
        shift: false,
        ..Default::default()
    };
    assert!(keybinding_matches_input(
        "Mod+Shift+Plus",
        &de_plus,
        Platform::Linux
    ));

    // Safe macOS TIS probe and dead-key guard (macOS 27 requires main thread; test thread returns false safely).
    let _snap = read_current_keyboard_layout();
    let _guard_installed = install_menu_dead_key_guard();
}

#[test]
fn app_menus_and_throttled_rebuild_scheduler() {
    let cfg = AppMenuConfig::default();
    let mac_menus = build_app_menus(&cfg, Platform::Darwin);
    let mac_names: Vec<&str> = mac_menus.iter().map(|m| m.name.as_ref()).collect();
    assert_eq!(mac_names, vec!["Orca", "Edit", "View", "Window", "Help"]);

    let win_menus = build_app_menus(&cfg, Platform::Win32);
    let win_names: Vec<&str> = win_menus.iter().map(|m| m.name.as_ref()).collect();
    assert_eq!(win_names, vec!["File", "Edit", "View", "Window", "Help"]);

    let mut sched = MenuRebuildScheduler::new(Duration::from_millis(16));
    let t0 = Instant::now();
    assert!(sched.request_rebuild(&cfg, t0));
    assert_eq!(sched.rebuild_count(), 1);

    // Identical config does not trigger a rebuild.
    assert!(!sched.request_rebuild(&cfg, t0 + Duration::from_millis(32)));
    assert_eq!(sched.rebuild_count(), 1);

    // Bursty changes inside throttle window coalesce into a single pending rebuild.
    let mut cfg2 = cfg.clone();
    cfg2.window.can_move_tab_to_new_window = true;
    assert!(!sched.request_rebuild(&cfg2, t0 + Duration::from_millis(4)));
    cfg2.window.can_move_workspace_to_new_window = true;
    assert!(!sched.request_rebuild(&cfg2, t0 + Duration::from_millis(8)));
    assert!(sched.is_dirty());
    assert!(!sched.flush_if_due(&cfg2, t0 + Duration::from_millis(10)));
    assert!(sched.flush_if_due(&cfg2, t0 + Duration::from_millis(20)));
    assert_eq!(sched.rebuild_count(), 2);
}

#[test]
fn dispatch_latency_is_well_under_100_microseconds() {
    let mut overrides = BTreeMap::new();
    overrides.insert("worktree.palette".to_owned(), vec!["Mod+K".to_owned()]);
    let dispatcher = KeybindingDispatcher::from_overrides(Platform::Darwin, &overrides);
    let sample = Keystroke {
        modifiers: Modifiers {
            platform: true,
            ..Default::default()
        },
        key: "k".to_owned(),
        key_char: None,
    };
    let opts = KeybindingMatchOptions {
        context: KeybindingContext::Terminal,
        terminal_shortcut_policy: TerminalShortcutPolicy::OrcaFirst,
    };
    assert_eq!(
        dispatcher.match_gpui_keystroke(&sample, opts),
        Some("worktree.palette")
    );
    let avg = dispatcher.benchmark_dispatch(&sample, 50_000);
    println!("KEYMAP_DISPATCH_AVG_NS={}", avg.as_nanos());
    assert!(
        avg < Duration::from_micros(100),
        "dispatch latency {:?} exceeded 0.1 ms target",
        avg
    );
}
