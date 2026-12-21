//! Foreign readers against synthetic databases in temp dirs. Never real app data.
use std::path::Path;

use orca_db::foreign::cookies::{
    CookieStore, Partition, newest_importable_cookie_at, read_chromium_cookies,
    read_firefox_cookies,
};
use orca_db::foreign::{ForeignError, chromium_paths, opencode, read_database};
use rusqlite::Connection;

const CAP: u64 = 64 * 1024 * 1024;
const NOW: i64 = 1_800_000_000_000;
const HOUR: i64 = 3_600_000;

fn create(path: &Path, sql: &str) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(sql).unwrap();
    conn
}

fn count(path: &Path) -> orca_db::foreign::Result<i64> {
    read_database(path, CAP, |conn| {
        Ok(conn.query_row("SELECT count(*) FROM t", [], |row| row.get(0))?)
    })
}

fn listing(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = dir
        .read_dir()
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            (name, std::fs::read(entry.path()).unwrap())
        })
        .collect();
    files.sort();
    files
}

#[test]
fn reads_live_wal_rows_and_leaves_every_source_byte_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a b#1?.db");
    let writer = create(
        &path,
        "PRAGMA journal_mode = WAL; CREATE TABLE t(x); INSERT INTO t VALUES (1), (2);",
    );
    let before = listing(dir.path());
    assert_eq!(count(&path).unwrap(), 2);
    assert!(listing(dir.path()) == before, "source or sidecar changed");

    // Checkpointed and closed: a plain read-only open would recreate -wal and -shm here.
    drop(writer);
    let before = listing(dir.path());
    assert_eq!(before.len(), 1);
    assert_eq!(count(&path).unwrap(), 2);
    assert!(listing(dir.path()) == before, "source or sidecar changed");
}

#[test]
fn an_exclusively_locked_database_is_still_readable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Cookies");
    let writer = create(&path, "CREATE TABLE t(x); INSERT INTO t VALUES (1);");
    writer
        .execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE;")
        .unwrap();
    assert_eq!(count(&path).unwrap(), 1);
}

#[test]
fn a_change_during_the_read_reruns_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.db");
    let writer = create(&path, "CREATE TABLE t(x);");
    let mut runs = 0;
    let rows: i64 = read_database(&path, CAP, |conn| {
        runs += 1;
        if runs == 1 {
            writer.execute("INSERT INTO t VALUES (1)", []).unwrap();
        }
        Ok(conn.query_row("SELECT count(*) FROM t", [], |row| row.get(0))?)
    })
    .unwrap();
    assert_eq!((runs, rows), (2, 1));
}

#[test]
fn refuses_hot_journals_oversized_copies_writes_and_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.db");
    let writer = create(
        &path,
        "PRAGMA journal_mode = WAL; CREATE TABLE t(x); INSERT INTO t VALUES (1);",
    );
    let too_large = read_database(&path, 100, |_| Ok(()));
    assert!(matches!(
        too_large,
        Err(ForeignError::TooLarge { limit: 100 })
    ));
    for sql in ["DELETE FROM t", "ATTACH ':memory:' AS other"] {
        assert!(read_database(&path, CAP, |conn| Ok(conn.execute_batch(sql)?)).is_err());
    }
    drop(writer);

    let journal = dir.path().join("x.db-journal");
    std::fs::write(&journal, b"\xd9\xd5\x05\xf9\x20\xa1\x63\xd7rest").unwrap();
    assert!(matches!(count(&path), Err(ForeignError::Changed)));
    std::fs::write(&journal, [0; 512]).unwrap();
    assert_eq!(count(&path).unwrap(), 1);

    let missing = dir.path().join("missing.db");
    assert!(matches!(count(&missing), Err(ForeignError::NotFound)));
    assert!(!missing.exists());
}

#[cfg(unix)]
#[test]
fn refuses_symlinks_and_fifos_but_follows_parent_folders() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir(&real).unwrap();
    drop(create(&real.join("x.db"), "CREATE TABLE t(x);"));
    symlink(&real, dir.path().join("linked")).unwrap();
    symlink(real.join("x.db"), dir.path().join("link.db")).unwrap();
    assert_eq!(count(&dir.path().join("linked/x.db")).unwrap(), 0);
    let link = count(&dir.path().join("link.db"));
    assert!(matches!(link, Err(ForeignError::NotRegularFile)));

    symlink(real.join("x.db"), real.join("x.db-wal")).unwrap();
    let wal = count(&real.join("x.db"));
    assert!(matches!(wal, Err(ForeignError::NotRegularFile)));

    let fifo = dir.path().join("fifo.db");
    let name = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    // SAFETY: NUL-terminated path that outlives the call.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    assert!(matches!(count(&fifo), Err(ForeignError::NotRegularFile)));
}

#[tokio::test]
async fn run_reports_a_panicking_reader() {
    let outcome = orca_db::foreign::run(|| -> orca_db::foreign::Result<()> { panic!("x") }).await;
    assert!(matches!(outcome, Err(ForeignError::Panicked)));
}

fn chromium_time(ms: i64) -> i64 {
    ms * 1000 + 11_644_473_600_000_000
}

#[test]
fn chromium_rows_keep_ciphertext_and_flag_unreadable_partitions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Cookies");
    drop(create(
        &path,
        "CREATE TABLE meta(key, value); INSERT INTO meta VALUES ('version', '24');
         CREATE TABLE cookies(host_key TEXT, name TEXT, path TEXT, value TEXT,
           encrypted_value BLOB, expires_utc INTEGER, is_secure INTEGER, is_httponly INTEGER,
           samesite INTEGER, priority INTEGER, top_frame_site_key TEXT,
           has_cross_site_ancestor INTEGER);
         INSERT INTO cookies VALUES
          ('.a.test', 'plain', '/', 'hunter2', X'', 13300000000000001, 1, 0, 1, 2, '', 0),
          ('a.test', 'enc', '/p', '', X'763130FF00', 0, 1, 1, -1, 1, 'https://top.test', 1),
          ('a.test', 'bad', '/', '', X'763130', 0, 1, 1, -1, 1, 'https://top.test:8443', 1),
          ('b.test', 'other', '/', '', X'', 0, 0, 0, 0, 1, '', 0);",
    ));
    let store = read_chromium_cookies(&path, |host| host.ends_with("a.test")).unwrap();
    assert_eq!(store.schema_version, Some(24));
    let [plain, enc, bad] = &store.cookies[..] else {
        panic!("expected 3 rows, got {}", store.cookies.len());
    };
    assert_eq!(plain.value.0, b"hunter2");
    assert_eq!(plain.expires_utc, 13_300_000_000_000_001);
    assert_eq!(plain.partition, Partition::Unpartitioned);
    assert_eq!(enc.encrypted_value.0, b"v10\xff\0");
    assert!(enc.secure && enc.http_only && enc.same_site == -1);
    let expected = Partition::Partitioned {
        top_level_site: "https://top.test".into(),
        has_cross_site_ancestor: true,
    };
    assert_eq!(enc.partition, expected);
    assert_eq!(bad.partition, Partition::Unreadable);
    assert!(!format!("{store:?}").contains("hunter2"));
}

#[test]
fn newest_chromium_cookie_skips_what_an_import_cannot_use() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Cookies");
    let db = create(
        &path,
        "CREATE TABLE cookies(creation_utc INTEGER, last_update_utc INTEGER, host_key TEXT,
           name TEXT, encrypted_value BLOB, expires_utc INTEGER, has_expires INTEGER,
           top_frame_site_key TEXT)",
    );
    for (host, name, created, updated, expires, enc, site) in [
        ("github.com", "_gh_sess", -5, 0, 1, "v10xx", ""),
        (".gist.github.com", "logged_in", -6, -3, 1, "", ""),
        (".github.com", "app_bound", -1, 0, 1, "v20xx", ""),
        ("github.com", "expired", -2, 0, -1, "v10xx", ""),
        ("github.com", "part", -1, 0, 1, "v10xx", "https://x.test"),
        (".google.com", "SID", -4, 0, 1, "v10xx", ""),
        (".google.com", "SIDCC", -1, 0, 1, "v10xx", ""),
        ("notgithub.com", "s", 0, 0, 1, "v10xx", ""),
        ("sub.aXb.example", "s", 0, 0, 1, "v10xx", ""),
    ] {
        db.execute(
            "INSERT INTO cookies VALUES (?, ?, ?, ?, ?, ?, 1, ?)",
            (
                chromium_time(NOW + created * HOUR),
                (updated != 0).then(|| chromium_time(NOW + updated * HOUR)),
                host,
                name,
                enc.as_bytes(),
                chromium_time(NOW + expires * HOUR),
                site,
            ),
        )
        .unwrap();
    }
    let newest =
        |site| newest_importable_cookie_at(&path, CookieStore::Chromium, site, NOW).unwrap();
    assert_eq!(newest("github.com"), Some(NOW - 3 * HOUR));
    assert_eq!(newest("google.com"), Some(NOW - 4 * HOUR));
    assert_eq!(newest("a_b.example"), None);
    assert_eq!(newest("gitlab.com"), None);
}

#[test]
fn firefox_reads_both_expiry_units_and_isolated_contexts() {
    for (schema, unit) in [(16, 1), (15, 1000)] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cookies.sqlite");
        let db = create(
            &path,
            &format!(
                "CREATE TABLE moz_cookies(host TEXT, name TEXT, value TEXT, path TEXT,
                   expiry INTEGER, creationTime INTEGER, isSecure INTEGER, isHttpOnly INTEGER,
                   sameSite INTEGER, isPartitionedAttributeSet INTEGER, originAttributes TEXT);
                 PRAGMA user_version = {schema}"
            ),
        );
        let chips = "^partitionKey=%28https%2Cexample.com%29";
        for (host, name, created, expires, partitioned, origin) in [
            (".figma.com", "sess", -2, 1, 0, ""),
            (".figma.com", "chips", -1, 1, 1, chips),
            (".figma.com", "container", 0, 1, 0, "^userContextId=2"),
            (
                ".figma.com",
                "ported",
                0,
                1,
                1,
                "^partitionKey=%28https%2Cx.test%2C81%29",
            ),
            (".figma.com", "expired", 0, -1, 0, ""),
            (".google.com", "SID", -3, 1, 0, ""),
            (".google.com", "SIDCC", 0, 1, 0, ""),
        ] {
            db.execute(
                "INSERT INTO moz_cookies VALUES (?, ?, 'v', '/', ?, ?, 1, 0, 0, ?, ?)",
                (
                    host,
                    name,
                    (NOW + expires * HOUR) / unit,
                    (NOW + created * HOUR) * 1000,
                    partitioned,
                    origin,
                ),
            )
            .unwrap();
        }
        let newest =
            |site| newest_importable_cookie_at(&path, CookieStore::Firefox, site, NOW).unwrap();
        assert_eq!(newest("figma.com"), Some(NOW - HOUR));
        assert_eq!(newest("google.com"), Some(NOW - 3 * HOUR));

        let rows = read_firefox_cookies(&path, |host| host == ".figma.com").unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].expiry, ((NOW + HOUR) / 1000) as f64);
        assert_eq!(rows[0].partition_key.as_deref(), Some(""));
        assert_eq!(
            rows[1].partition_key.as_deref(),
            Some("(https,example.com)")
        );
        assert_eq!(rows[2].partition_key, None);
    }
}

#[test]
fn chromium_roots_follow_each_platform_and_the_newest_linux_install() {
    use chromium_paths::{CHROMIUM_BROWSERS, Platform, cookies_path};
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().to_path_buf();
    let env = |name: &str| match name {
        "HOME" => Some(home.clone().into_os_string()),
        "LOCALAPPDATA" => Some(home.join("Local").into_os_string()),
        _ => None,
    };
    let chrome = &CHROMIUM_BROWSERS[0];
    let mac = home.join("Library/Application Support/Google/Chrome");
    assert_eq!(chrome.root(Platform::MacOs, &env), Some(mac));
    let win = home.join("Local/Google/Chrome/User Data");
    assert_eq!(chrome.root(Platform::Windows, &env), Some(win));
    let native = home.join(".config/google-chrome");
    assert_eq!(chrome.root(Platform::Linux, &env), Some(native.clone()));
    let arc = &CHROMIUM_BROWSERS[2];
    assert_eq!(arc.root(Platform::Linux, &env), None);

    let flatpak = home.join(".var/app/com.google.Chrome/config/google-chrome");
    for (root, age) in [(&native, 60), (&flatpak, 0)] {
        std::fs::create_dir_all(root).unwrap();
        let state = std::fs::File::create(root.join("Local State")).unwrap();
        let at = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
        state.set_modified(at).unwrap();
    }
    assert_eq!(chrome.root(Platform::Linux, &env), Some(flatpak.clone()));

    std::fs::create_dir_all(flatpak.join("Default/Network")).unwrap();
    std::fs::write(flatpak.join("Default/Cookies"), "").unwrap();
    let legacy = cookies_path(&flatpak, "Default").unwrap();
    assert_eq!(legacy, flatpak.join("Default/Cookies"));
    std::fs::write(flatpak.join("Default/Network/Cookies"), "").unwrap();
    let network = cookies_path(&flatpak, "Default").unwrap();
    assert_eq!(network, flatpak.join("Default/Network/Cookies"));
    for escape in ["", ".", "..", "../Default", "a/b", "a\\b", "C:"] {
        assert_eq!(cookies_path(&flatpak, escape), None, "{escape}");
    }
}

#[test]
fn opencode_discovery_matches_channel_files_only() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join(".local").join("share").join("opencode");
    std::fs::create_dir_all(&data).unwrap();
    for name in [
        "opencode.db",
        "opencode-next.db",
        "opencode-.db",
        "other.db",
        "opencode.db-wal",
    ] {
        std::fs::write(data.join(name), "").unwrap();
    }
    let found = opencode::databases(dir.path(), &|_| None).unwrap();
    assert_eq!(
        found,
        [data.join("opencode-next.db"), data.join("opencode.db")]
    );
    let select = |value: &'static str| {
        opencode::databases(dir.path(), &move |name| {
            (name == "OPENCODE_DB").then(|| value.into())
        })
        .unwrap()
    };
    assert_eq!(select("other.db"), [data.join("other.db")]);
    assert!(select(":memory:").is_empty());
}

#[test]
fn opencode_lists_sessions_across_the_v2_import() {
    use opencode::Generation::{V1, V2};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("opencode.db");
    let writer = create(
        &path,
        r#"PRAGMA journal_mode = WAL;
         CREATE TABLE session(id TEXT, parent_id TEXT, directory TEXT, title TEXT, model TEXT,
           time_created INTEGER, time_updated INTEGER, time_archived INTEGER, tokens_input INTEGER);
         CREATE TABLE message(id TEXT, session_id TEXT, data TEXT);
         INSERT INTO session VALUES
          ('old', NULL, '/w', 'Old', '{"modelID":" m1 "}', 10, 0, NULL, 7),
          ('new', NULL, '/w', NULL, NULL, 10, 30, NULL, 0),
          ('child', 'old', '/w', NULL, NULL, 10, 40, NULL, 0),
          ('archived', NULL, '/w', NULL, NULL, 10, 50, 60, 0);
         INSERT INTO message VALUES ('m1', 'old', '{"role":"user"}'),
          ('m2', 'old', '{"role":"system"}'), ('m3', 'old', 'broken');"#,
    );
    let ids = |generation, limit| -> Vec<String> {
        let rows = opencode::list_sessions(&path, generation, limit).unwrap();
        rows.into_iter().map(|row| row.id).collect()
    };
    assert_eq!(ids(V1, None), ["new", "old"]);
    assert_eq!(ids(V1, Some(1)), ["new"]);
    assert!(ids(V2, None).is_empty());

    let old = opencode::read_session(&path, "old").unwrap().unwrap();
    assert_eq!(old.model.as_deref(), Some("m1"));
    assert_eq!((old.tokens_input, old.message_count), (7, 1));
    assert_eq!(opencode::read_session(&path, "nope").unwrap(), None);

    writer
        .execute_batch(
            r#"CREATE TABLE session_v2(id TEXT, time_created INTEGER, time_updated INTEGER);
             INSERT INTO session_v2 VALUES ('new', 10, 30);
             CREATE TABLE kv(key, value, time_updated);
             INSERT INTO kv VALUES ('migration.v1-v2', '{"phase":"completed"}', 35);
             INSERT INTO session VALUES ('late', NULL, '/w', NULL, NULL, 36, 36, NULL, 0);"#,
        )
        .unwrap();
    assert_eq!(ids(V1, None), ["late"], "imported V1 rows must not return");
    assert_eq!(ids(V2, None), ["new"]);
    let asked = ["archived", "new", "gone"].map(String::from);
    let stored = opencode::stored_session_ids(&path, &asked).unwrap();
    assert_eq!(stored, ["archived", "new"].map(String::from).into());
}

#[test]
fn opencode_binder_cursor_keeps_sessions_of_the_same_millisecond() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("opencode.db");
    assert!(opencode::binder_sessions(&path, 0, "").unwrap().is_empty());
    drop(create(
        &path,
        "CREATE TABLE session(id TEXT, directory TEXT, time_created INTEGER);
         INSERT INTO session VALUES ('b', '/w', 5), ('a', '/w', 5), ('c', '/w', 6), ('z', '/w', 4);",
    ));
    let rows = opencode::binder_sessions(&path, 5, "a").unwrap();
    let ids: Vec<_> = rows.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids, ["b", "c"]);
}

#[test]
fn opencode_prompt_failure_never_borrows_an_earlier_turn() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("opencode.db");
    let db = create(
        &path,
        r#"CREATE TABLE session_message(id, session_id, seq, type, data, time_created);
         INSERT INTO session_message VALUES ('u1', 's', 1, 'user', '{}', 100),
          ('a1', 's', 2, 'assistant', '{"error":{"type":"rate","message":"slow","status":429,
            "retryAfterMs":50,"response":{"body":"{\"error\":{\"type\":\"quota\"}}"}}}', 110);"#,
    );
    let failure = opencode::prompt_failure(&path, "s", 90, 120)
        .unwrap()
        .unwrap();
    assert_eq!(failure.input_id, "u1");
    assert_eq!((failure.status, failure.resets_at), (Some(429), Some(160)));
    assert_eq!(failure.response_kind.as_deref(), Some("quota"));
    assert_eq!(
        opencode::prompt_failure(&path, "s", 105, 120).unwrap(),
        None
    );
    db.execute_batch("INSERT INTO session_message VALUES ('u2', 's', 3, 'user', '{}', 115)")
        .unwrap();
    assert_eq!(opencode::prompt_failure(&path, "s", 90, 120).unwrap(), None);
}

#[test]
fn opencode_credentials_go_only_to_opencode_and_never_to_debug() {
    let read = |integration: &str, value: &str| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.db");
        let db = create(
            &path,
            "CREATE TABLE credential(id, integration_id, value, active, time_created)",
        );
        db.execute(
            "INSERT INTO credential VALUES ('1', ?, ?, 1, 1)",
            (integration, value),
        )
        .unwrap();
        opencode::go_credential(&path, NOW).unwrap()
    };
    let go = read("opencode-go", r#"{"type":"key","key":" sk-1 "}"#).unwrap();
    assert!(matches!(&go, opencode::GoCredential::Go { key } if key.0 == "sk-1"));
    assert!(!format!("{go:?}").contains("sk-1"));
    assert_eq!(
        read("opencode-go", r#"{"type":"key","key":"a\r\nb"}"#),
        None
    );

    let console = |expires: i64, server: &str| {
        let value = format!(
            r#"{{"type":"oauth","access":"tok","expires":{expires},
                "metadata":{{"orgID":"org_1","server":"{server}"}}}}"#
        );
        read("opencode", &value)
    };
    assert!(console(0, "https://console.opencode.ai").is_some());
    assert!(console(NOW + 1, "https://opencode.ai/x").is_some());
    assert_eq!(console(NOW, "https://opencode.ai"), None);
    for server in [
        "http://opencode.ai",
        "https://opencode.ai:8443",
        "https://opencode.ai.evil.test",
        "https://opencode.ai@evil.test",
    ] {
        assert_eq!(console(0, server), None, "{server}");
    }
}
