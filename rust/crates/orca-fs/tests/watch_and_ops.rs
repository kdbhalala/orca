//! Focused tests for T25 (watcher dedupe, filter, bounded buffer) and T26 (path traversal, previews, ops).

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use orca_fs::ops::{
    BINARY_PROBE_BYTES, FileEntryType, FileWriteDiskConflict, FileWriteResult, FsError,
    ListDirOptions, PreviewOptions, RasterImageDimensions, ResolveOptions, WorkspacePathGuard,
    assert_raster_image_within_limits, compare_file_names, create_dir_no_clobber_sync,
    create_file_sync, delete_path_sync, detect_image_file_signature, disk_baseline_signature,
    file_preview_extension, has_binary_file_extension, is_binary_buffer, is_windows_unusable_name,
    join_safe_relative_path, list_dir_sync, previewable_binary_byte_limit, read_file_chunk_sync,
    read_file_preview_sync, read_file_sync, read_raster_image_dimensions, rename_no_clobber_sync,
    stat_path_sync, write_file_if_unchanged_sync, write_file_sync,
};
use orca_fs::watch::{
    FileWatchEventBuffer, FsChangeEvent, FsChangeKind, MAX_BUFFERED_FILE_WATCH_EVENTS,
    WATCH_BATCH_INTERVAL_MS, WATCH_BATCH_LEADING_MS, WatchFilter, WatchManager, WatchMode,
    WatchOptions, watch_batch_flush_delay_ms,
};

#[test]
fn path_guard_rejects_traversal_absolute_and_nul() {
    let ws = tempfile::tempdir().expect("tempdir");
    let guard = WorkspacePathGuard::new(ws.path());

    assert!(join_safe_relative_path(ws.path(), "../secret").is_err());
    assert!(join_safe_relative_path(ws.path(), "a/../../secret").is_err());
    assert!(join_safe_relative_path(ws.path(), "/etc/passwd").is_err());
    assert!(join_safe_relative_path(ws.path(), r"C:\Windows\System32").is_err());
    assert!(join_safe_relative_path(ws.path(), r"\\server\share\file").is_err());
    assert!(join_safe_relative_path(ws.path(), "foo\0bar").is_err());

    assert!(
        guard
            .resolve_relative("../outside.txt", ResolveOptions::default())
            .is_err()
    );
    assert!(
        guard
            .resolve(Path::new("/etc/passwd"), ResolveOptions::default())
            .is_err()
    );

    let nested = guard
        .resolve_relative("src/sub/../main.rs", ResolveOptions::default())
        .expect("safe in-root relative path");
    assert!(nested.ends_with(Path::new("src").join("main.rs")));
}

#[cfg(unix)]
#[test]
fn path_guard_rejects_symlink_and_dangling_symlink_escapes() {
    use std::os::unix::fs::symlink;

    let ws = tempfile::tempdir().expect("ws tempdir");
    let outside = tempfile::tempdir().expect("outside tempdir");
    let secret = outside.path().join("secret.txt");
    fs::write(&secret, "top-secret").expect("write secret");

    let link = ws.path().join("escape.txt");
    symlink(&secret, &link).expect("symlink");

    let dangling_target = outside.path().join("will-be-created.txt");
    let dangling_link = ws.path().join("dangling.txt");
    symlink(&dangling_target, &dangling_link).expect("dangling symlink");

    let guard = WorkspacePathGuard::new(ws.path());
    assert!(matches!(
        read_file_sync(&guard, &link, 1024),
        Err(FsError::PathOutsideAllowedRoots(_))
    ));
    assert!(matches!(
        write_file_sync(&guard, &link, "pwned"),
        Err(FsError::PathOutsideAllowedRoots(_))
    ));
    assert!(matches!(
        write_file_sync(&guard, &dangling_link, "pwned"),
        Err(FsError::PathOutsideAllowedRoots(_))
    ));
    assert!(!dangling_target.exists());

    // Ancestor symlink escape must fail even with preserve_symlink.
    let dir_link = ws.path().join("outside_dir");
    symlink(outside.path(), &dir_link).expect("dir symlink");
    assert!(matches!(
        guard.resolve(
            &dir_link.join("secret.txt"),
            ResolveOptions {
                preserve_symlink: true,
            },
        ),
        Err(FsError::PathOutsideAllowedRoots(_))
    ));

    // Deleting the leaf symlink removes only the link, leaving the outside target intact.
    delete_path_sync(&guard, &link, false).expect("delete symlink");
    assert!(!link.exists());
    assert!(secret.exists());
}

#[test]
fn windows_unusable_names_caught() {
    assert!(is_windows_unusable_name("CON"));
    assert!(is_windows_unusable_name("nul.txt"));
    assert!(is_windows_unusable_name("COM1"));
    assert!(is_windows_unusable_name("lpt9.log"));
    assert!(is_windows_unusable_name("notes.md:stream"));
    assert!(is_windows_unusable_name("trailing."));
    assert!(is_windows_unusable_name("trailing "));
    assert!(is_windows_unusable_name("bad?name"));
    assert!(!is_windows_unusable_name("normal.rs"));
    assert!(!is_windows_unusable_name("console.ts"));
}

#[test]
fn preview_caps_binary_detection_and_image_dimensions() {
    let ws = tempfile::tempdir().expect("tempdir");
    let guard = WorkspacePathGuard::new(ws.path());

    // Text head preview cap.
    let text_path = ws.path().join("long.txt");
    let payload = "abcdefghij".repeat(100);
    fs::write(&text_path, &payload).expect("write");

    let head = read_file_preview_sync(
        &guard,
        &text_path,
        &PreviewOptions {
            max_text_bytes: 25,
            ..Default::default()
        },
    )
    .expect("preview head");
    assert!(!head.is_binary);
    assert!(head.truncated);
    assert_eq!(head.byte_length, 1000);
    assert_eq!(head.content.len(), 25);

    let strict = read_file_preview_sync(
        &guard,
        &text_path,
        &PreviewOptions {
            max_text_bytes: 25,
            reject_oversized_text: true,
            ..Default::default()
        },
    );
    assert!(matches!(
        strict,
        Err(FsError::FileTooLarge {
            actual: 1000,
            limit: 25
        })
    ));

    // Binary probe boundary: NUL at byte 8191 -> binary; NUL at byte 8192 -> text.
    let mut bin_buf = vec![b'a'; BINARY_PROBE_BYTES];
    bin_buf[BINARY_PROBE_BYTES - 1] = 0;
    assert!(is_binary_buffer(&bin_buf));

    let mut text_buf = vec![b'a'; BINARY_PROBE_BYTES + 1];
    text_buf[BINARY_PROBE_BYTES] = 0;
    assert!(!is_binary_buffer(&text_buf));

    assert!(has_binary_file_extension("photo.PNG"));
    assert!(!has_binary_file_extension("icon.svg"));
    assert!(!has_binary_file_extension(".gitignore"));
    assert_eq!(file_preview_extension(".env"), "");
    assert_eq!(file_preview_extension("dir/a.JPEG"), ".jpeg");

    // Minimal valid PNG header (32x16).
    let mut png = vec![
        137, 80, 78, 71, 13, 10, 26, 10, // signature
        0, 0, 0, 13, // IHDR length
        b'I', b'H', b'D', b'R', 0, 0, 0, 32, // width = 32
        0, 0, 0, 16, // height = 16
    ];
    assert_eq!(
        detect_image_file_signature(&png).map(|s| s.mime_type),
        Some("image/png")
    );
    assert_eq!(
        read_raster_image_dimensions(&png),
        Some(RasterImageDimensions {
            width: 32,
            height: 16
        })
    );
    assert_eq!(
        assert_raster_image_within_limits(&png, "image/png").expect("valid png"),
        Some(RasterImageDimensions {
            width: 32,
            height: 16
        })
    );

    // Oversized PNG header (40000x1 > 32768px cap).
    png[16..20].copy_from_slice(&40_000u32.to_be_bytes());
    png[20..24].copy_from_slice(&1u32.to_be_bytes());
    assert!(assert_raster_image_within_limits(&png, "image/png").is_err());

    // Transport budget check.
    assert_eq!(previewable_binary_byte_limit(100), 9);
}

#[test]
fn listing_sort_write_preconditions_and_chunk_reads() {
    let ws = tempfile::tempdir().expect("tempdir");
    let guard = WorkspacePathGuard::new(ws.path());

    fs::create_dir(ws.path().join("z_dir")).expect("mkdir");
    fs::write(ws.path().join("file10.txt"), "ten").expect("write");
    fs::write(ws.path().join("file2.txt"), "two").expect("write");
    fs::create_dir(ws.path().join("node_modules")).expect("mkdir");

    let mut ignore = HashSet::new();
    ignore.insert("node_modules".to_string());
    let listed = list_dir_sync(
        &guard,
        ws.path(),
        &ListDirOptions {
            ignore_names: ignore,
            ..Default::default()
        },
    )
    .expect("list_dir");
    let names: Vec<&str> = listed.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["z_dir", "file2.txt", "file10.txt"]);
    assert!(compare_file_names("file2.txt", "file10.txt").is_lt());

    let paged = list_dir_sync(
        &guard,
        ws.path(),
        &ListDirOptions {
            offset: 1,
            max_entries: Some(1),
            ..Default::default()
        },
    )
    .expect("paged");
    assert_eq!(paged.total, 4);
    assert!(paged.truncated);
    assert_eq!(paged.entries.len(), 1);

    // Precondition write checks.
    let target = ws.path().join("doc.txt");
    let initial = "hello world";
    write_file_sync(&guard, &target, initial).expect("write");
    let sig = disk_baseline_signature(initial);
    // Hardcoded expectation verifying exact JS/TS FNV parity.
    assert_eq!(sig, "d58b3fa7-60b6e995-b");

    let unchanged = write_file_if_unchanged_sync(
        &guard,
        &target,
        initial,
        &orca_fs::ops::FileWriteDiskPrecondition {
            expected_signature: sig.clone(),
            allow_missing: false,
            require_lossless_utf8: true,
            create_mode: None,
        },
    )
    .expect("unchanged");
    assert!(matches!(
        unchanged,
        FileWriteResult::Ok {
            ok: true,
            unchanged: Some(true),
        }
    ));

    let conflict = write_file_if_unchanged_sync(
        &guard,
        &target,
        "new",
        &orca_fs::ops::FileWriteDiskPrecondition {
            expected_signature: "0-0-0".to_string(),
            allow_missing: false,
            require_lossless_utf8: true,
            create_mode: None,
        },
    )
    .expect("conflict");
    assert!(matches!(
        conflict,
        FileWriteResult::Conflict {
            ok: false,
            disk_conflict: FileWriteDiskConflict::Changed,
        }
    ));

    // Create/rename/stat/chunk.
    let new_file = ws.path().join("created.txt");
    create_file_sync(&guard, &new_file).expect("create");
    assert!(create_file_sync(&guard, &new_file).is_err());
    let new_dir = ws.path().join("sub");
    create_dir_no_clobber_sync(&guard, &new_dir).expect("mkdir");
    assert!(create_dir_no_clobber_sync(&guard, &new_dir).is_err());
    let renamed = ws.path().join("renamed.txt");
    rename_no_clobber_sync(&guard, &new_file, &renamed).expect("rename");
    assert!(!new_file.exists() && renamed.exists());

    let st = stat_path_sync(&guard, &target).expect("stat");
    assert_eq!(st.entry_type, FileEntryType::File);
    assert_eq!(st.size, initial.len() as u64);

    let chunk = read_file_chunk_sync(&guard, &target, 6, 5).expect("chunk");
    assert_eq!(chunk.bytes_read, 5);
    assert!(chunk.eof);
    assert_eq!(chunk.content_base64, "d29ybGQ=");
    assert!(read_file_chunk_sync(&guard, &target, 0, 0).is_err());
}

#[tokio::test]
async fn watcher_deduplicates_roots_and_delivers_filtered_events() {
    let ws = tempfile::tempdir().expect("tempdir");
    let mgr = WatchManager::new();

    let mut sub1 = mgr.watch_default(ws.path()).expect("sub1");
    let mut sub2 = mgr.watch_default(ws.path()).expect("sub2");
    assert_eq!(mgr.active_root_count(), 1);
    assert_eq!(mgr.subscriber_count(ws.path()), 2);

    // Ignored dir write should not surface; normal file write should reach both subscribers.
    fs::create_dir(ws.path().join("node_modules")).expect("mkdir");
    fs::write(ws.path().join("node_modules").join("skip.js"), "x").expect("write ignored");
    let visible = ws.path().join("hello.rs");
    fs::write(&visible, "fn main() {}").expect("write visible");

    tokio::time::timeout(Duration::from_secs(5), async {
        for subscriber in [&mut sub1, &mut sub2] {
            loop {
                let batch = subscriber.recv().await.expect("stream open");
                assert!(
                    !batch
                        .iter()
                        .any(|e| e.absolute_path.contains("node_modules"))
                );
                if batch.iter().any(|e| e.absolute_path.ends_with("hello.rs")) {
                    break;
                }
            }
        }
    })
    .await
    .expect("both subscribers receive hello.rs");

    sub1.close();
    assert_eq!(mgr.active_root_count(), 1);
    assert_eq!(mgr.subscriber_count(ws.path()), 1);

    sub2.close();
    assert_eq!(mgr.active_root_count(), 0);
    assert_eq!(mgr.subscriber_count(ws.path()), 0);
}

#[test]
fn watch_buffer_overflow_and_filter_rules() {
    let mut buf = FileWatchEventBuffer::new(3);
    let sample = |name: &str| FsChangeEvent {
        kind: FsChangeKind::Update,
        absolute_path: name.to_string(),
        old_absolute_path: None,
        is_directory: Some(false),
    };
    buf.push(&[sample("a"), sample("b")]);
    assert_eq!(buf.len(), 2);
    buf.push(&[sample("c"), sample("d")]);
    assert!(buf.is_overflowed());
    let drained = buf.take();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].kind, FsChangeKind::Overflow);
    assert!(!buf.is_overflowed());
    assert_eq!(MAX_BUFFERED_FILE_WATCH_EVENTS, 5_000);

    // Batch cadence mirrors TS helper.
    assert_eq!(
        watch_batch_flush_delay_ms(100, 0, WATCH_BATCH_LEADING_MS, WATCH_BATCH_INTERVAL_MS),
        75
    );
    assert_eq!(
        watch_batch_flush_delay_ms(110, 100, WATCH_BATCH_LEADING_MS, WATCH_BATCH_INTERVAL_MS),
        90
    );

    let filter = WatchFilter::new(
        ws_root_path(),
        &WatchOptions {
            mode: WatchMode::Shallow,
            include: vec!["HEAD".into(), "logs/HEAD".into()],
            ..Default::default()
        },
    )
    .expect("shallow filter");
    assert!(filter.should_emit(&filter.root().join("HEAD")));
    assert!(filter.should_emit(&filter.root().join("logs/HEAD")));
    assert!(!filter.should_emit(&filter.root().join("objects/ab/cd")));
    assert!(filter.is_shallow_include_parent(&filter.root().join("logs")));
}

fn ws_root_path() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        std::path::PathBuf::from(r"C:\repo\.git")
    }
    #[cfg(not(windows))]
    {
        std::path::PathBuf::from("/repo/.git")
    }
}
