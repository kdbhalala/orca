//! Messages reader against a synthetic chat.db. Never the real one.
#![cfg(target_os = "macos")]

use orca_db::foreign::ForeignError;
use orca_db::foreign::imessage::{
    ChatTarget, canonical_email, canonical_peer, has_full_disk_access, read_messages,
};
use rusqlite::Connection;

const START: i64 = 1_796_083_200_000;
const APPLE_EPOCH_MS: i64 = 978_307_200_000;

struct Fixture {
    writer: Connection,
    path: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chat.db");
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE handle(id, service);
             CREATE TABLE chat(guid, chat_identifier, service_name, style, account_login);
             CREATE TABLE chat_handle_join(chat_id, handle_id);
             CREATE TABLE chat_message_join(chat_id, message_id);
             CREATE TABLE message(guid, text, attributedBody, handle_id DEFAULT 1,
               service DEFAULT 'iMessage', account DEFAULT 'E:self@example.test',
               destination_caller_id DEFAULT 'self@example.test', date, is_from_me,
               associated_message_type DEFAULT 0, item_type DEFAULT 0, group_action_type DEFAULT 0,
               date_edited DEFAULT 0, cache_has_attachments DEFAULT 0, balloon_bundle_id);
             INSERT INTO handle VALUES ('self@example.test', 'iMessage'),
               ('outsider@example.test', 'iMessage');
             INSERT INTO chat VALUES ('iMessage;-;self@example.test', 'self@example.test',
               'iMessage', 45, 'E:self@example.test');
             INSERT INTO chat_handle_join VALUES (1, 1);",
        )
        .unwrap();
    Fixture {
        writer,
        path,
        _dir: dir,
    }
}

impl Fixture {
    fn add(&self, text: Option<&str>, rich: Option<Vec<u8>>, from_me: bool, at: i64) -> i64 {
        self.writer
            .execute(
                "INSERT INTO message(guid, text, attributedBody, date, is_from_me)
                 VALUES (hex(randomblob(8)), ?, ?, ?, ?)",
                (text, rich, (at - APPLE_EPOCH_MS) * 1_000_000, from_me),
            )
            .unwrap();
        let id = self.writer.last_insert_rowid();
        self.writer
            .execute("INSERT INTO chat_message_join VALUES (1, ?)", [id])
            .unwrap();
        id
    }

    fn read(&self) -> orca_db::foreign::Result<(Vec<String>, usize)> {
        read_messages(&self.path, |source| {
            let page = source.messages(&target(), 0, source.high, START - 500, START)?;
            assert!(!format!("{page:?}").contains("secret"));
            let texts = page.messages.into_iter().map(|m| m.text.0).collect();
            Ok((texts, page.invalid))
        })
    }
}

fn target() -> ChatTarget {
    ChatTarget {
        address: "self@example.test".into(),
        chat_guid: "iMessage;-;self@example.test".into(),
        account_id: "example-account".into(),
        dedicated_account: None,
        destinations: Vec::new(),
    }
}

/// The frame Messages writes, spelled in hex independently of the decoder's constant.
fn rich(size: &[u8], text: &str) -> Vec<u8> {
    let header = "040b73747265616d747970656481e803840140848484124e5341747472696275746564537472696e67008484084e534f626a656374008592848484084e53537472696e67019484012b";
    let mut frame: Vec<u8> = (0..header.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&header[i..i + 2], 16).unwrap())
        .collect();
    frame.extend(size);
    frame.extend(text.as_bytes());
    frame.extend([0x86, 0x84, 2, 105, 73, 1, 0, 0x86]);
    frame
}

#[test]
fn returns_only_fresh_text_from_the_verified_chat() {
    let db = fixture();
    db.add(Some("secret plain"), None, true, START);
    let short = "\u{201c}hi\u{201d}\n\u{1f34f}";
    db.add(None, Some(rich(&[short.len() as u8], short)), false, START);
    let long = "x".repeat(300);
    db.add(None, Some(rich(&[0x81, 0x2c, 0x01], &long)), false, START);
    db.add(Some("old import"), None, true, START - 1000);
    db.add(Some("from the future"), None, true, START + 5000);
    for change in [
        "handle_id = 2",
        "service = 'SMS'",
        "destination_caller_id = 'other@example.test'",
        "account = 'E:other@example.test'",
        "associated_message_type = 2000",
        "date_edited = 1",
    ] {
        let id = db.add(Some("wrong"), None, false, START);
        db.writer
            .execute(
                &format!("UPDATE message SET {change} WHERE ROWID = ?"),
                [id],
            )
            .unwrap();
    }
    let shared = db.add(Some("in two chats"), None, true, START);
    db.writer
        .execute("INSERT INTO chat_message_join VALUES (2, ?)", [shared])
        .unwrap();
    // A frame cut short or with leading noise must not yield a partial command.
    let mut cut = rich(&[8], "run this");
    cut.truncate(cut.len() - 9);
    db.add(None, Some(cut), false, START);
    db.add(
        None,
        Some([b"noise".to_vec(), rich(&[2], "hi")].concat()),
        false,
        START,
    );
    db.add(
        None,
        Some(rich(&[0x82, 0xff, 0xff, 0xff, 0xff], "hi")),
        false,
        START,
    );

    let (texts, invalid) = db.read().unwrap();
    assert_eq!(texts, ["secret plain", short, &long]);
    assert_eq!(invalid, 3);
}

#[test]
fn refuses_a_chat_that_changed_hands() {
    let db = fixture();
    let found = read_messages(&db.path, |source| {
        source.find_chat_guid("self@example.test")
    });
    assert_eq!(found.unwrap(), Some(target().chat_guid));
    db.writer
        .execute("INSERT INTO chat_handle_join VALUES (1, 2)", [])
        .unwrap();
    assert!(matches!(db.read(), Err(ForeignError::ParticipantsChanged)));
    db.writer
        .execute("UPDATE chat SET account_login = 'E:other@example.test'", [])
        .unwrap();
    assert!(matches!(db.read(), Err(ForeignError::ChatChanged)));
}

#[test]
fn missing_disk_access_is_reported_not_retried_as_corruption() {
    use std::os::unix::fs::PermissionsExt;
    let db = fixture();
    assert!(has_full_disk_access(&db.path).unwrap());
    std::fs::set_permissions(&db.path, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert!(!has_full_disk_access(&db.path).unwrap());
    assert!(matches!(db.read(), Err(ForeignError::PermissionDenied)));
}

#[test]
fn canonical_addresses_match_the_typescript_rules() {
    for (raw, expected) in [
        ("iMessage;-;E:Me@Example.TEST", Some("me@example.test")),
        ("mailto:a@b", Some("a@b")),
        ("a@b@c", None),
        ("a b@c", None),
        ("+1 (415) 555-0100", Some("+14155550100")),
        ("P:+44 (0)20 7946 0958", Some("+442079460958")),
        ("\u{202a}tel:+442079460958\u{202c}", Some("+442079460958")),
        ("+1415555010", None),
        ("4155550100", None),
        ("+0123456789", None),
        ("+1415555010x", None),
    ] {
        assert_eq!(canonical_peer(raw).as_deref(), expected, "{raw}");
    }
    assert_eq!(canonical_email("+14155550100"), None);
}
