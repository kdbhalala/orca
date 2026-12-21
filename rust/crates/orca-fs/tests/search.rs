use std::fs;
use std::path::Path;

use orca_fs::search::{
    BundledRipgrepEnv, CancelToken, FILE_INVENTORY_MAX_PATH_BYTES, MAX_LINE_CONTENT_LENGTH,
    QuickOpenListOptions, RgOutputMode, RipgrepFilenameDecoder, SearchAccumulator, SearchError,
    SearchFileResult, SearchMatch, SearchOptions, SearchResult, build_exclude_path_prefixes,
    build_rg_args, bundled_ripgrep_command, finalize, ingest_rg_json_line,
    limit_search_result_to_content_budget, list_quick_open_files, normalize_quick_open_rg_line,
    run_text_search, should_exclude_quick_open_rel_path, to_bundled_ripgrep_platform,
    to_rg_include_globs,
};
use serde_json::{Value, json};
use tempfile::TempDir;

fn fixture_dir() -> TempDir {
    // On macOS, /tmp avoids crowded inherited $TMPDIR slowing getcwd() on unreadable roots.
    #[cfg(target_os = "macos")]
    {
        if let Ok(base) = fs::canonicalize("/tmp") {
            return tempfile::tempdir_in(base).expect("tempdir in /tmp");
        }
    }
    tempfile::tempdir().expect("tempdir")
}

fn rg_available() -> bool {
    let rg = bundled_ripgrep_command(false, &BundledRipgrepEnv::current_dev());
    std::process::Command::new(rg)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

async fn search_in(
    root: &Path,
    query: &str,
    use_regex: bool,
    include_pattern: Option<&str>,
) -> SearchResult {
    run_text_search(
        &SearchOptions {
            query: query.to_string(),
            root_path: root.to_string_lossy().into_owned(),
            use_regex: Some(use_regex),
            include_pattern: include_pattern.map(str::to_string),
            ..Default::default()
        },
        None,
    )
    .await
    .expect("search succeeds")
}

type MatchCoords = (u64, usize, usize);

fn matches_by_file(result: &SearchResult) -> Vec<(String, Vec<MatchCoords>)> {
    result
        .files
        .iter()
        .map(|f| {
            (
                f.relative_path.clone(),
                f.matches
                    .iter()
                    .map(|m| (m.line, m.column, m.match_length))
                    .collect(),
            )
        })
        .collect()
}

// --- Ported from src/shared/file-search/text-search.test.ts ---

#[test]
fn build_rg_args_excludes_vcs_metadata_after_broad_include() {
    let args = build_rg_args(
        "needle",
        ".",
        &SearchOptions {
            include_pattern: Some("*".to_string()),
            ..Default::default()
        },
    );
    let include_idx = args.iter().position(|a| a == "**/*").expect("include glob");
    let vcs_idx = args
        .iter()
        .position(|a| a == "!{.git,.jj}")
        .expect("vcs exclude");
    assert!(vcs_idx > include_idx);
}

#[test]
fn build_rg_args_anchors_dot_slash_excludes() {
    let args = build_rg_args(
        "needle",
        ".",
        &SearchOptions {
            exclude_pattern: Some("./dist, out".to_string()),
            ..Default::default()
        },
    );
    let excludes: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| a.starts_with('!'))
        .collect();
    assert_eq!(excludes, vec!["!/dist", "!out", "!{.git,.jj}"]);
}

#[test]
fn to_rg_include_globs_matches_ts_cases() {
    let cases: &[(&str, &[&str])] = &[
        ("src", &["**/src", "**/src/**"]),
        ("src/", &["**/src/**"]),
        ("packages/app", &["packages/app", "packages/app/**"]),
        ("foo\\/", &["**/foo\\/**"]),
        ("/", &["!*"]),
        ("/,src/", &["**/src/**"]),
        ("/,!*.md", &["!*"]),
        ("!*.md", &["!*.md"]),
        ("#notes/a/", &["\\#notes/a/**"]),
        ("./src", &["/src", "/src/**"]),
        ("./src/", &["/src/**"]),
        ("./*.ts,!./gen", &["/*.ts", "/*.ts/**", "!/gen"]),
    ];
    for &(input, expected) in cases {
        assert_eq!(to_rg_include_globs(input), expected, "input={input:?}");
    }
}

fn make_match_json(path: &str, line: u64, subs: &[(usize, usize)], text: &str) -> Vec<u8> {
    let submatches: Vec<Value> = subs
        .iter()
        .map(|&(start, end)| json!({ "start": start, "end": end }))
        .collect();
    serde_json::to_vec(&json!({
        "type": "match",
        "data": {
            "path": { "text": path },
            "line_number": line,
            "lines": { "text": format!("{text}\n") },
            "submatches": submatches,
        }
    }))
    .expect("json")
}

#[test]
fn ingest_creates_fallback_match_when_submatches_empty() {
    let mut acc = SearchAccumulator::new();
    let line = make_match_json("/root/a.ts", 4, &[], "foobar");
    let verdict = ingest_rg_json_line(&line, "/root", &mut acc, 100);
    assert_eq!(verdict, orca_fs::search::IngestVerdict::Continue);
    assert_eq!(acc.total_matches, 1);
    let file = acc.file_map.values().next().expect("file");
    assert_eq!(file.match_count, Some(1));
    assert_eq!(
        file.matches,
        vec![SearchMatch {
            line: 4,
            column: 1,
            match_length: 1,
            line_content: "foobar".to_string(),
            display_column: None,
            display_match_length: None,
        }]
    );
}

#[test]
fn ingest_keeps_empty_line_match_navigable_when_submatches_empty() {
    let mut acc = SearchAccumulator::new();
    let line = make_match_json("/root/a.ts", 5, &[], "");
    ingest_rg_json_line(&line, "/root", &mut acc, 100);
    let file = acc.file_map.values().next().expect("file");
    assert_eq!(file.match_count, Some(1));
    assert_eq!(
        file.matches,
        vec![SearchMatch {
            line: 5,
            column: 1,
            match_length: 0,
            line_content: String::new(),
            display_column: None,
            display_match_length: None,
        }]
    );
}

#[test]
fn ingest_stops_at_max_results_and_sets_truncated() {
    let mut acc = SearchAccumulator::new();
    let line = make_match_json("/root/a.ts", 1, &[(0, 1), (2, 3), (4, 5)], "a b c");
    let verdict = ingest_rg_json_line(&line, "/root", &mut acc, 2);
    assert_eq!(verdict, orca_fs::search::IngestVerdict::Stop);
    assert!(acc.truncated);
    assert_eq!(acc.total_matches, 2);
    let file = acc.file_map.values().next().expect("file");
    assert_eq!(file.match_count, Some(2));
}

#[test]
fn ingest_streams_submatches_bounded_without_buffering() {
    // Build a single JSON line with 10,000 submatches; only retain max_results = 3.
    let mut raw = String::from(
        r#"{"type":"match","data":{"path":{"text":"/root/big.txt"},"line_number":1,"lines":{"text":""#,
    );
    raw.push_str(&"a ".repeat(10_000));
    raw.push_str(r#"\n"},"submatches":["#);
    for i in 0..10_000usize {
        if i > 0 {
            raw.push(',');
        }
        let s = i * 2;
        raw.push_str(&format!(r#"{{"start":{s},"end":{}}}"#, s + 1));
    }
    raw.push_str("]}}");

    let mut acc = SearchAccumulator::new();
    let verdict = ingest_rg_json_line(raw.as_bytes(), "/root", &mut acc, 3);
    assert_eq!(verdict, orca_fs::search::IngestVerdict::Stop);
    assert!(acc.truncated);
    assert_eq!(acc.total_matches, 3);
    let file = acc.file_map.values().next().expect("file");
    assert_eq!(file.matches.len(), 3);
    assert_eq!(file.matches[0].display_column, Some(1));
    assert!(file.matches[0].line_content.ends_with('…'));
    assert!(file.matches[0].line_content.encode_utf16().count() <= MAX_LINE_CONTENT_LENGTH + 2);
}

#[test]
fn finalize_orders_files_by_code_unit_path_order() {
    let mut acc = SearchAccumulator::new();
    for path in ["b/two.md", "a/x/one.md", "a-b/z.md", "b/one.md", "a/y.md"] {
        let abs = format!("/root/{path}");
        let line = make_match_json(&abs, 1, &[(0, 3)], "foo");
        ingest_rg_json_line(&line, "/root", &mut acc, 100);
    }
    let result = finalize(acc);
    let paths: Vec<&str> = result
        .files
        .iter()
        .map(|f| f.relative_path.as_str())
        .collect();
    assert_eq!(
        paths,
        vec!["a-b/z.md", "a/x/one.md", "a/y.md", "b/one.md", "b/two.md"]
    );
}

#[test]
fn search_result_serializes_as_camel_case_json() {
    let result = SearchResult {
        files: vec![SearchFileResult {
            file_path: "/root/a.ts".to_string(),
            relative_path: "a.ts".to_string(),
            matches: vec![SearchMatch {
                line: 2,
                column: 5,
                match_length: 3,
                line_content: "let foo = 1;".to_string(),
                display_column: None,
                display_match_length: None,
            }],
            match_count: Some(1),
        }],
        total_matches: 1,
        truncated: false,
    };
    let val = serde_json::to_value(&result).expect("serialize");
    assert_eq!(
        val,
        json!({
            "files": [{
                "filePath": "/root/a.ts",
                "relativePath": "a.ts",
                "matches": [{
                    "line": 2,
                    "column": 5,
                    "matchLength": 3,
                    "lineContent": "let foo = 1;"
                }],
                "matchCount": 1
            }],
            "totalMatches": 1,
            "truncated": false
        })
    );
}

// --- Ported from src/shared/file-search/search-result-transport-budget.test.ts ---

#[test]
fn limit_search_result_to_content_budget_retains_complete_matches_and_counts_utf8() {
    let matches: Vec<SearchMatch> = [1, 3, 5]
        .into_iter()
        .map(|column| SearchMatch {
            line: 1,
            column,
            match_length: 1,
            line_content: "\u{0001}界".repeat(20),
            display_column: None,
            display_match_length: None,
        })
        .collect();
    let file = SearchFileResult {
        file_path: "a".to_string(),
        relative_path: "a".to_string(),
        matches: matches.clone(),
        match_count: Some(3),
    };
    let result = limit_search_result_to_content_budget(
        SearchResult {
            files: vec![file],
            total_matches: 3,
            truncated: false,
        },
        Some(600),
    );
    assert_eq!(result.total_matches, 2);
    assert!(result.truncated);
    assert_eq!(result.files.len(), 1);
    assert_eq!(
        result.files[0].matches,
        vec![matches[0].clone(), matches[1].clone()]
    );
    assert_eq!(result.files[0].match_count, Some(2));
    assert_eq!(serde_json::to_vec(&result).expect("json").len(), 578);
}

#[test]
fn utf16_offsets_count_emoji_as_two_code_units() {
    let mut acc = SearchAccumulator::new();
    let text = "🎉 foo";
    // "🎉 " is 5 UTF-8 bytes, 3 UTF-16 code units.
    let line = make_match_json("/root/emoji.txt", 1, &[(5, 8)], text);
    ingest_rg_json_line(&line, "/root", &mut acc, 10);
    let m = &acc.file_map.values().next().expect("file").matches[0];
    assert_eq!(m.column, 4);
    assert_eq!(m.match_length, 3);
}

// --- Ported from src/shared/ripgrep/ripgrep-filename-decoder.test.ts ---

#[test]
fn filename_decoder_preserves_split_scalars_bom_and_replacement_char() {
    let mut decoder = RipgrepFilenameDecoder::new(false);
    let text = "\u{FEFF}日本語😀\u{FFFD}\0";
    let mut decoded = Vec::new();
    for &b in text.as_bytes() {
        decoded.extend(decoder.decode(&[b]).expect("decode"));
    }
    assert!(decoder.finish().expect("finish").is_none());
    assert_eq!(decoded, vec!["\u{FEFF}日本語😀\u{FFFD}"]);
}

#[test]
fn filename_decoder_skips_only_invalid_utf8_name_split_across_chunks() {
    let mut decoder = RipgrepFilenameDecoder::new(false);
    let mut out = decoder.decode(b"a.txt\0caf").expect("chunk1");
    out.extend(decoder.decode(b"\xe9.txt\0b.txt\0").expect("chunk2"));
    assert!(decoder.finish().expect("finish").is_none());
    assert_eq!(out, vec!["a.txt", "b.txt"]);
}

#[test]
fn filename_decoder_returns_unterminated_final_name_and_drops_truncated_scalar() {
    let mut decoder = RipgrepFilenameDecoder::new(false);
    let out = decoder.decode(b"a.txt\0b.txt").expect("decode");
    assert_eq!(out, vec!["a.txt"]);
    assert_eq!(decoder.finish().expect("finish").as_deref(), Some("b.txt"));

    let mut truncated = RipgrepFilenameDecoder::new(false);
    let out2 = truncated.decode(&[0x61, 0, 0xf0, 0x9f]).expect("decode");
    assert_eq!(out2, vec!["a"]);
    assert!(truncated.finish().expect("finish").is_none());
}

#[test]
fn filename_decoder_refuses_name_beyond_path_cap() {
    let mut decoder = RipgrepFilenameDecoder::new(false);
    let long = vec![b'a'; FILE_INVENTORY_MAX_PATH_BYTES];
    assert!(decoder.decode(&long).expect("exact cap").is_empty());
    let err = decoder.decode(b"a").expect_err("over cap");
    assert!(matches!(err, SearchError::FilenameTooLong));
}

#[test]
fn filename_decoder_rejects_wsl_backslash_when_enabled() {
    let mut wsl = RipgrepFilenameDecoder::new(true);
    let err = wsl.decode(b"./a\\b.txt\0").expect_err("reject backslash");
    assert!(matches!(err, SearchError::InvalidWslBackslash));

    let mut normal = RipgrepFilenameDecoder::new(false);
    assert_eq!(
        normal.decode(b"./a\\b.txt\0").expect("allow"),
        vec!["./a\\b.txt"]
    );
}

// --- Ported from src/shared/quick-open/quick-open-filter.test.ts ---

#[test]
fn exclude_prefixes_and_boundaries_match_windows_unc_and_posix() {
    assert_eq!(
        build_exclude_path_prefixes(
            "/home/u/repo",
            &[
                "/home/u/repo/..env".to_string(),
                "/home/u/repo/..workspace/app".to_string(),
                "/home/u/repo/../outside".to_string(),
            ]
        ),
        vec!["..env", "..workspace/app"]
    );
    for (root, excluded) in [
        ("C:\\Repo", "C:\\Repo\\trees\\one"),
        (
            "\\\\server\\share\\repo",
            "\\\\server\\share\\repo\\trees\\one",
        ),
    ] {
        let prefixes = build_exclude_path_prefixes(root, &[excluded.to_string()]);
        assert_eq!(prefixes, vec!["trees/one"]);
        assert!(should_exclude_quick_open_rel_path(
            "trees/one/file.ts",
            &prefixes
        ));
        assert!(!should_exclude_quick_open_rel_path(
            "trees/one-more/file.ts",
            &prefixes
        ));
    }
    assert!(!should_exclude_quick_open_rel_path(
        "packages/app2/x.ts",
        &["packages/app".to_string()]
    ));
    assert!(!should_exclude_quick_open_rel_path(
        "packages/application",
        &["packages/app".to_string()]
    ));
}

#[test]
fn normalize_quick_open_rg_line_handles_dot_dot_and_cr() {
    assert_eq!(
        normalize_quick_open_rg_line("./..fixtures/a.ts", RgOutputMode::CwdRelative).as_deref(),
        Some("..fixtures/a.ts")
    );
    assert_eq!(
        normalize_quick_open_rg_line("..env", RgOutputMode::CwdRelative).as_deref(),
        Some("..env")
    );
    assert_eq!(
        normalize_quick_open_rg_line("../outside.ts", RgOutputMode::CwdRelative),
        None
    );
    assert_eq!(
        normalize_quick_open_rg_line("..", RgOutputMode::CwdRelative),
        None
    );
    assert_eq!(
        normalize_quick_open_rg_line(
            "/root/a.ts\r",
            RgOutputMode::Absolute { root_path: "/root" }
        )
        .as_deref(),
        Some("a.ts\r")
    );
}

#[test]
fn bundled_ripgrep_discovery_packaged_vs_dev() {
    assert_eq!(
        to_bundled_ripgrep_platform("macos", "aarch64"),
        Some("darwin-arm64")
    );
    assert_eq!(
        to_bundled_ripgrep_platform("windows", "x86_64"),
        Some("win32-x64")
    );
    assert_eq!(
        to_bundled_ripgrep_platform("linux", "x86_64"),
        Some("linux-x64")
    );

    let tmp = fixture_dir();
    let packaged_env = BundledRipgrepEnv {
        resources_path: Some(tmp.path().join("resources")),
        app_path: Some(tmp.path().join("app")),
        dev_checkout_root: Some(tmp.path().join("checkout")),
        is_packaged: true,
    };
    let cmd = bundled_ripgrep_command(false, &packaged_env);
    // Packaged builds never fall back to bare `rg` or checkout `node_modules`.
    assert!(cmd.is_absolute());
    assert!(cmd.starts_with(tmp.path().join("resources")));
}

// --- Ported from src/main/ripgrep/bundled-ripgrep-text-search.test.ts ---

#[tokio::test]
async fn text_search_matches_crlf_and_include_patterns() {
    if !rg_available() {
        return;
    }
    let dir = fixture_dir();
    let root = dir.path();
    fs::write(root.join("unix.txt"), "a = 1;\nb = 2;\n").expect("write");
    fs::write(root.join("win.txt"), "a = 1;\r\nb = 2;\r\n").expect("write");

    assert_eq!(
        matches_by_file(&search_in(root, "1;$", true, None).await),
        vec![
            ("unix.txt".to_string(), vec![(1, 5, 2)]),
            ("win.txt".to_string(), vec![(1, 5, 2)]),
        ]
    );
    assert_eq!(
        matches_by_file(&search_in(root, "1;\\r$", true, None).await),
        vec![("win.txt".to_string(), vec![(1, 5, 3)])]
    );
    assert_eq!(
        matches_by_file(&search_in(root, "1;\\U0000000D$", true, None).await),
        vec![("win.txt".to_string(), vec![(1, 5, 3)])]
    );
    assert_eq!(
        matches_by_file(&search_in(root, "1;\\z|none$", true, None).await),
        vec![("unix.txt".to_string(), vec![(1, 5, 2)])]
    );
    assert_eq!(
        matches_by_file(&search_in(root, "(?x)( ?-m)1;$", true, None).await),
        vec![("unix.txt".to_string(), vec![(1, 5, 2)])]
    );

    // Folder starting with #
    fs::create_dir_all(root.join("#drafts")).expect("mkdir");
    fs::write(root.join("#drafts/note.txt"), "a = 1;\n").expect("write");
    assert_eq!(
        matches_by_file(&search_in(root, "1;$", true, Some("#drafts/**")).await),
        vec![("#drafts/note.txt".to_string(), vec![(1, 5, 2)])]
    );

    // Nested include folders and bare /
    for d in ["src", "packages/app/src", "other"] {
        fs::create_dir_all(root.join(d)).expect("mkdir");
    }
    fs::write(root.join("src/y.txt"), "a = 1;\n").expect("write");
    fs::write(root.join("packages/app/src/n.txt"), "a = 1;\n").expect("write");
    fs::write(root.join("other/src"), "a = 1;\n").expect("write");

    let rels = |res: SearchResult| -> Vec<String> {
        res.files.into_iter().map(|f| f.relative_path).collect()
    };
    assert_eq!(
        rels(search_in(root, "1;$", true, Some("src")).await),
        vec!["other/src", "packages/app/src/n.txt", "src/y.txt"]
    );
    assert_eq!(
        rels(search_in(root, "1;$", true, Some("src/")).await),
        vec!["packages/app/src/n.txt", "src/y.txt"]
    );
    assert!(rels(search_in(root, "1;$", true, Some("/")).await).is_empty());
}

#[tokio::test]
async fn text_search_cancellation_and_caps() {
    if !rg_available() {
        return;
    }
    let dir = fixture_dir();
    let root = dir.path();
    let content = "needle line\n".repeat(500);
    fs::write(root.join("many.txt"), content).expect("write");

    let capped = run_text_search(
        &SearchOptions {
            query: "needle".to_string(),
            root_path: root.to_string_lossy().into_owned(),
            max_results: Some(7),
            ..Default::default()
        },
        None,
    )
    .await
    .expect("capped search");
    assert_eq!(capped.total_matches, 7);
    assert!(capped.truncated);

    let cancel = CancelToken::new();
    cancel.cancel();
    let err = run_text_search(
        &SearchOptions {
            query: "needle".to_string(),
            root_path: root.to_string_lossy().into_owned(),
            ..Default::default()
        },
        Some(&cancel),
    )
    .await
    .expect_err("cancelled");
    assert!(matches!(err, SearchError::Cancelled));
}

#[cfg(unix)]
#[tokio::test]
async fn text_search_skips_unreadable_entries_but_fails_bad_regex_and_unreadable_root() {
    use std::os::unix::fs::PermissionsExt;

    if !rg_available() {
        return;
    }
    // Skip when running as root (chmod 0 does not block reads).
    if std::process::Command::new("id")
        .arg("-u")
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
    {
        return;
    }

    let dir = fixture_dir();
    let root = dir.path();
    fs::write(root.join("unix.txt"), "a = 1;\nb = 2;\n").expect("write");
    fs::write(root.join("win.txt"), "a = 1;\r\nb = 2;\r\n").expect("write");
    let secret = root.join("secret.txt");
    let locked = root.join("locked");
    fs::write(&secret, "a = 1;\n").expect("write");
    fs::create_dir(&locked).expect("mkdir");
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).expect("chmod");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod");

    let empty = search_in(root, "no-such-text", true, None).await;
    assert!(empty.files.is_empty());
    assert!(!empty.truncated);

    let hits = search_in(root, "b = 2", true, None).await;
    let paths: Vec<&str> = hits
        .files
        .iter()
        .map(|f| f.relative_path.as_str())
        .collect();
    assert_eq!(paths, vec!["unix.txt", "win.txt"]);
    assert!(!hits.truncated);

    let bad_regex = run_text_search(
        &SearchOptions {
            query: "(".to_string(),
            root_path: root.to_string_lossy().into_owned(),
            use_regex: Some(true),
            ..Default::default()
        },
        None,
    )
    .await
    .expect_err("bad regex fails");
    assert!(bad_regex.to_string().contains("Search failed (2)"));

    fs::set_permissions(root, fs::Permissions::from_mode(0o300)).expect("chmod root");
    let unreadable_root = run_text_search(
        &SearchOptions {
            query: "b = 2".to_string(),
            root_path: root.to_string_lossy().into_owned(),
            use_regex: Some(true),
            ..Default::default()
        },
        None,
    )
    .await;
    // Restore permissions before asserting so TempDir cleanup always succeeds.
    let _ = fs::set_permissions(root, fs::Permissions::from_mode(0o700));
    let _ = fs::set_permissions(&secret, fs::Permissions::from_mode(0o600));
    let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o700));
    let err = unreadable_root.expect_err("unreadable root fails");
    assert!(err.to_string().contains("Search failed (2)"));
}

#[tokio::test]
async fn quick_open_excludes_nested_worktree_only_at_root() {
    if !rg_available() {
        return;
    }
    let dir = fixture_dir();
    let root = dir.path();
    for file in [
        "wt/inside.ts",
        "src/wt/keep.ts",
        "top.ts",
        "node_modules/pkg/index.js",
        ".git/HEAD",
    ] {
        let p = root.join(file);
        fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        fs::write(&p, "").expect("write");
    }

    for include_ignored in [Some(false), Some(true)] {
        let mut files = list_quick_open_files(
            &QuickOpenListOptions {
                root_path: root.to_path_buf(),
                exclude_paths: vec![root.join("wt").to_string_lossy().into_owned()],
                include_ignored,
                ..Default::default()
            },
            None,
        )
        .await
        .expect("list files");
        files.sort();
        assert_eq!(files, vec!["src/wt/keep.ts", "top.ts"]);
    }

    // Cap enforcement
    let capped = list_quick_open_files(
        &QuickOpenListOptions {
            root_path: root.to_path_buf(),
            exclude_paths: vec![root.join("wt").to_string_lossy().into_owned()],
            max_results: Some(1),
            include_ignored: Some(false),
            ..Default::default()
        },
        None,
    )
    .await
    .expect("capped list");
    assert_eq!(capped.len(), 1);
}
