use orca_agents::claude::ChatEvent;
use orca_chat::{Cursor, DATABASE_FILE, Error, Journal};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const SCHEMA: &str = include_str!("../assets/schema.sql");

fn open_db(dir: &std::path::Path) -> Connection {
    Connection::open(dir.join(DATABASE_FILE)).unwrap()
}

fn layout(db: &Connection) -> (i64, BTreeSet<String>) {
    let sql = db
        .prepare("SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let version = db
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    (version, sql)
}

async fn chat(dir: &std::path::Path) -> Journal {
    let journal = Journal::open(dir).await.unwrap();
    journal.chat("s", "w", "/tmp").await.unwrap();
    journal
}

#[tokio::test]
async fn a_new_file_has_todays_schema_and_is_private() {
    let dir = tempfile::tempdir().unwrap();
    let journal = chat(dir.path()).await;
    let reference = Connection::open_in_memory().unwrap();
    reference.execute_batch(SCHEMA).unwrap();
    assert_eq!(layout(&open_db(dir.path())), layout(&reference));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| p.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(dir.path()), 0o700);
        assert_eq!(mode(&dir.path().join(DATABASE_FILE)), 0o600);
    }
    journal.close().await.unwrap();
}

#[tokio::test]
async fn a_second_writer_and_an_unknown_version_are_refused_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let journal = chat(dir.path()).await;
    assert!(matches!(
        Journal::open(dir.path()).await,
        Err(Error::Locked)
    ));
    journal.close().await.unwrap();
    drop(journal);
    open_db(dir.path())
        .execute_batch("PRAGMA journal_mode=DELETE; PRAGMA user_version = 3;")
        .unwrap();
    let before = std::fs::read(dir.path().join(DATABASE_FILE)).unwrap();
    assert!(matches!(
        Journal::open(dir.path()).await,
        Err(Error::Schema(3))
    ));
    assert_eq!(
        std::fs::read(dir.path().join(DATABASE_FILE)).unwrap(),
        before
    );
}

#[tokio::test]
async fn a_write_that_fails_reaches_the_caller_and_is_not_lost_silently() {
    let dir = tempfile::tempdir().unwrap();
    let journal = chat(dir.path()).await;
    let blocker = open_db(dir.path());
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(journal.user_message("s", "m1", "hello").await.is_err());
    assert!(journal.failure().is_some());
    blocker.execute_batch("ROLLBACK").unwrap();
    journal.user_message("s", "m2", "again").await.unwrap();
    assert!(journal.failure().is_none());
    let page = journal.history("s", None, 10).await.unwrap();
    assert_eq!(texts(&page), ["again"]);
}

fn texts(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["body"]["blocks"][0]["text"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn pages_and_the_live_follow_neither_skip_nor_repeat() {
    let dir = tempfile::tempdir().unwrap();
    let journal = chat(dir.path()).await;
    for n in 0..5 {
        journal
            .user_message("s", &format!("m{n}"), &n.to_string())
            .await
            .unwrap();
    }
    let newest = journal.history("s", None, 2).await.unwrap();
    let head = newest["headSequence"].as_i64().unwrap();
    // Arrives between the first page and everything after it.
    journal.user_message("s", "m5", "5").await.unwrap();
    let cursor: Cursor = newest["cursor"].as_str().unwrap().parse().unwrap();
    let older = journal.history("s", Some(cursor), 10).await.unwrap();
    assert_eq!(texts(&older), ["0", "1", "2"]);
    assert_eq!(texts(&newest), ["3", "4"]);
    assert_eq!(older["cursor"], json!(null));
    let live = journal.changes("s", head).await.unwrap();
    assert_eq!(texts(&live), ["5"]);
    // Nothing uncommitted shows, and a commit moves the watch.
    let mut committed = journal.committed();
    committed.borrow_and_update();
    journal.offer(
        "s",
        &[(
            ChatEvent::Error {
                kind: json!("x"),
                status: Value::Null,
            },
            None,
        )],
    );
    journal.flush().await.unwrap();
    let after = live["sequence"].as_i64().unwrap();
    assert_eq!(journal.changes("s", after).await.unwrap()["more"], false);
}
