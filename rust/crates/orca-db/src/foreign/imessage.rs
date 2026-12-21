//! The macOS Messages database. Ports messages-snapshot.ts, verified-chat.ts, text-codec.ts,
//! imessage-address.ts and the read side of chat-db-reader.ts. Cursors, dedupe and send state are
//! Orca's own data and belong to the connector (T53).

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, Row};

use super::{ForeignError, Result, Secret, integer, read_database, text};

// Clones on APFS cost no bytes; the cap bounds the fallback when temp is on another volume.
const MAX_COPY_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const APPLE_EPOCH_MS: i64 = 978_307_200_000;
const MAX_BODY_BYTES: usize = 262_144;
/// The only typedstream NSString frame accepted; anything else could yield a partial command.
const RICH_TEXT_HEADER: &[u8] = b"\x04\x0bstreamtyped\x81\xe8\x03\x84\x01\x40\x84\x84\x84\x12\
NSAttributedString\x00\x84\x84\x08NSObject\x00\x85\x92\x84\x84\x84\x08NSString\x01\x94\x84\x01+";

/// The one direct chat Orca may read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatTarget {
    /// Canonical email or phone number of the other side.
    pub address: String,
    pub chat_guid: String,
    pub account_id: String,
    /// Set when Messages is signed in to an account of its own for Orca.
    pub dedicated_account: Option<String>,
    pub destinations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: i64,
    pub guid: String,
    pub from_me: bool,
    pub created_ms: i64,
    pub text: Secret<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MessagePage {
    pub messages: Vec<Message>,
    /// Messages in range whose body could not be decoded.
    pub invalid: usize,
}

/// One consistent view of the Messages database.
pub struct MessagesSnapshot<'a> {
    pub conn: &'a Connection,
    /// Changes when Messages replaces its database; row ids belong to one file.
    pub file: &'a str,
    pub high: i64,
}

pub fn default_path(home: &Path) -> PathBuf {
    home.join("Library/Messages/chat.db")
}

/// Whether Orca has Full Disk Access. macOS shows no prompt for this check.
pub fn has_full_disk_access(path: &Path) -> Result<bool> {
    match std::fs::File::open(path) {
        Ok(_) => Ok(true),
        Err(error) => match error.kind() {
            std::io::ErrorKind::PermissionDenied => Ok(false),
            std::io::ErrorKind::NotFound => Err(ForeignError::NotFound),
            _ => Err(ForeignError::Io(error)),
        },
    }
}

/// Runs `read` on a snapshot. It can run again when the source changed, so it must have no side
/// effects. Without Full Disk Access this returns `PermissionDenied`.
pub fn read_messages<T>(
    path: &Path,
    mut read: impl FnMut(&MessagesSnapshot<'_>) -> Result<T>,
) -> Result<T> {
    let file = identity(path)?;
    let value = read_database(path, MAX_COPY_BYTES, |conn| {
        let high = conn.query_row("SELECT coalesce(max(ROWID), 0) FROM message", [], |row| {
            row.get(0)
        })?;
        read(&MessagesSnapshot {
            conn,
            file: &file,
            high,
        })
    })?;
    if identity(path)? == file {
        Ok(value)
    } else {
        Err(ForeignError::Changed)
    }
}

fn identity(path: &Path) -> Result<String> {
    let meta = path.metadata().map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => ForeignError::NotFound,
        std::io::ErrorKind::PermissionDenied => ForeignError::PermissionDenied,
        _ => ForeignError::Io(error),
    })?;
    let born = meta
        .created()
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |age| age.as_nanos());
    Ok(format!("{}:{}:{born}", meta.dev(), meta.ino()))
}

impl MessagesSnapshot<'_> {
    /// Finds the single direct iMessage chat with `address`. Two matches are ambiguous.
    pub fn find_chat_guid(&self, address: &str) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT guid, chat_identifier FROM chat WHERE service_name = 'iMessage' AND style = 45",
        )?;
        let mut rows = stmt.query([])?;
        let mut found = None;
        while let Some(row) = rows.next()? {
            if peer(row, "chat_identifier")?.as_deref() != Some(address) {
                continue;
            }
            let guid = text(row, "guid")?.ok_or(ForeignError::ChatChanged)?;
            if found.replace(guid).is_some() {
                return Err(ForeignError::ChatChanged);
            }
        }
        Ok(found)
    }

    /// Returns the chat's row id after proving it is still the direct chat with `target`.
    pub fn verify_chat(&self, target: &ChatTarget) -> Result<i64> {
        let address = Some(target.address.as_str());
        let login = target.login();
        let mut stmt = self.conn.prepare(
            "SELECT ROWID AS id, chat_identifier, account_login FROM chat
             WHERE guid = ? AND service_name = 'iMessage' AND style = 45 LIMIT 2",
        )?;
        let mut rows = stmt.query([&target.chat_guid])?;
        let row = rows.next()?.ok_or(ForeignError::ChatChanged)?;
        let id: i64 = row.get("id")?;
        let account = peer(row, "account_login")?;
        let account_matches = !is_set(row, "account_login")?
            || account
                .is_some_and(|account| account == login || target.destinations.contains(&account));
        let matches = !target.account_id.is_empty()
            && !target.chat_guid.is_empty()
            && canonical_email(login).as_deref() == Some(login)
            && target.dedicated_account.as_deref() != address
            && canonical_peer(&target.address).as_deref() == address
            && peer(row, "chat_identifier")?.as_deref() == address
            && account_matches;
        if !matches || rows.next()?.is_some() {
            return Err(ForeignError::ChatChanged);
        }

        let mut stmt = self.conn.prepare(
            "SELECT h.id, h.service FROM chat_handle_join j
             LEFT JOIN handle h ON h.ROWID = j.handle_id WHERE j.chat_id = ? LIMIT 2",
        )?;
        let mut rows = stmt.query([id])?;
        let only_target = match rows.next()? {
            Some(row) => {
                text(row, "service")?.as_deref() == Some("iMessage")
                    && peer(row, "id")?.as_deref() == address
            }
            None => false,
        };
        if !only_target || rows.next()?.is_some() {
            return Err(ForeignError::ParticipantsChanged);
        }
        Ok(id)
    }

    /// Plain text messages of `target` with `after < id <= through`, sent from `since_ms` until
    /// `now_ms`. Verifies the chat first, and drops rows from another account, service or person.
    pub fn messages(
        &self,
        target: &ChatTarget,
        after: i64,
        through: i64,
        since_ms: i64,
        now_ms: i64,
    ) -> Result<MessagePage> {
        let chat = self.verify_chat(target)?;
        let mut envelopes = self.conn.prepare(
            "SELECT m.ROWID AS id, m.guid, m.account, m.destination_caller_id, m.is_from_me,
                    m.date, m.handle_id, h.id AS sender, h.service AS sender_service
             FROM message m JOIN chat_message_join j ON j.message_id = m.ROWID
             LEFT JOIN handle h ON h.ROWID = m.handle_id
             WHERE m.ROWID > ? AND m.ROWID <= ? AND j.chat_id = ?
               AND m.service = 'iMessage' AND m.is_from_me IN (0, 1)
               AND m.associated_message_type = 0 AND m.item_type = 0 AND m.group_action_type = 0
               AND m.date_edited = 0 AND m.cache_has_attachments = 0
               AND m.balloon_bundle_id IS NULL
               AND (SELECT count(*) FROM chat_message_join x WHERE x.message_id = m.ROWID) = 1
             ORDER BY m.ROWID",
        )?;
        let mut rows = envelopes.query((after, through, chat))?;
        let mut page = MessagePage::default();
        while let Some(row) = rows.next()? {
            let Some((id, guid, from_me, created_ms)) = envelope(row, target)? else {
                continue;
            };
            // One second of clock skew is allowed.
            if created_ms < since_ms || created_ms > now_ms.saturating_add(1000) {
                continue;
            }
            match self.body(id)? {
                Some(text) => page.messages.push(Message {
                    id,
                    guid,
                    from_me,
                    created_ms,
                    text: Secret(text),
                }),
                None => page.invalid += 1,
            }
        }
        Ok(page)
    }

    fn body(&self, id: i64) -> Result<Option<String>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT cast(nullif(text, '') AS BLOB) AS plain,
                    CASE WHEN text IS NULL OR text = '' THEN attributedBody END AS rich
             FROM message WHERE ROWID = ?",
        )?;
        let body = stmt
            .query_row([id], |row| {
                Ok(match (row.get_ref("plain")?, row.get_ref("rich")?) {
                    (ValueRef::Blob(plain), _) => decode_text(plain),
                    (_, ValueRef::Blob(rich)) => rich_payload(rich).and_then(decode_text),
                    _ => None,
                })
            })
            .optional()?;
        Ok(body.flatten())
    }
}

impl ChatTarget {
    fn login(&self) -> &str {
        self.dedicated_account.as_deref().unwrap_or(&self.address)
    }

    fn receives(&self, address: Option<String>) -> bool {
        address
            .is_some_and(|address| address == self.login() || self.destinations.contains(&address))
    }
}

fn envelope(row: &Row<'_>, target: &ChatTarget) -> Result<Option<(i64, String, bool, i64)>> {
    let Some(guid) = text(row, "guid")?.filter(|guid| !guid.is_empty()) else {
        return Ok(None);
    };
    let ValueRef::Integer(date) = row.get_ref("date")? else {
        return Ok(None);
    };
    if !target.receives(peer(row, "destination_caller_id")?)
        || (is_set(row, "account")? && !target.receives(peer(row, "account")?))
    {
        return Ok(None);
    }
    let from_me = integer(row, "is_from_me")? == Some(1);
    if target.dedicated_account.is_some() && from_me {
        return Ok(None);
    }
    let from_target = text(row, "sender_service")?.as_deref() == Some("iMessage")
        && peer(row, "sender")?.as_deref() == Some(&target.address);
    if (!from_me || is_set(row, "handle_id")?) && !from_target {
        return Ok(None);
    }
    let id = row.get("id")?;
    Ok(Some((id, guid, from_me, date / 1_000_000 + APPLE_EPOCH_MS)))
}

/// JavaScript truthiness of a cell: Messages writes "no account" as NULL, '' or 0.
fn is_set(row: &Row<'_>, column: &str) -> rusqlite::Result<bool> {
    Ok(!matches!(
        row.get_ref(column)?,
        ValueRef::Null | ValueRef::Integer(0) | ValueRef::Text(b"")
    ))
}

fn peer(row: &Row<'_>, column: &str) -> rusqlite::Result<Option<String>> {
    Ok(text(row, column)?.and_then(|raw| canonical_peer(&raw)))
}

fn decode_text(payload: &[u8]) -> Option<String> {
    if payload.len() > MAX_BODY_BYTES {
        return None;
    }
    let text = std::str::from_utf8(payload).ok()?;
    let blank = text.chars().all(|c| c.is_whitespace() || c == '\u{feff}');
    // U+FFFC marks an inline attachment.
    (!blank && !text.contains('\u{fffc}')).then(|| text.to_owned())
}

fn rich_payload(rich: &[u8]) -> Option<&[u8]> {
    if rich.len() > MAX_BODY_BYTES {
        return None;
    }
    let (marker, rest) = rich.strip_prefix(RICH_TEXT_HEADER)?.split_first()?;
    let (size, rest) = match marker {
        0..=0x7f => (usize::from(*marker), rest),
        0x81 => {
            let (size, rest) = rest.split_first_chunk::<2>()?;
            (usize::from(u16::from_le_bytes(*size)), rest)
        }
        0x82 => {
            let (size, rest) = rest.split_first_chunk::<4>()?;
            (usize::try_from(u32::from_le_bytes(*size)).ok()?, rest)
        }
        _ => return None,
    };
    (rest.get(size) == Some(&0x86)).then(|| &rest[..size])
}

/// Messages account logins are emails only, self-chat included.
pub fn canonical_email(raw: &str) -> Option<String> {
    let value = strip_prefixes(raw, &["mailto:", "e:"]);
    let (user, domain) = value.split_once('@')?;
    let valid = |part: &str| {
        !part.is_empty() && !part.contains(|c: char| c.is_whitespace() || ":;@".contains(c))
    };
    (valid(user) && valid(domain)).then(|| value.to_lowercase())
}

/// An email in lower case, or a phone number as `+` and digits; `None` for anything else.
pub fn canonical_peer(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.contains('@') {
        return canonical_email(value);
    }
    let visible: String = value
        .chars()
        .filter(|c| {
            !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}')
        })
        .collect();
    let number = strip_prefixes(visible.trim(), &["tel:", "p:"]).strip_prefix('+')?;
    // "+44 (0)20 ...": the trunk zero is not dialled after a country code.
    let code = number.bytes().take_while(u8::is_ascii_digit).count();
    let (country, rest) = number.split_at(code);
    let national = rest
        .trim_start_matches([' ', '\u{a0}', '\u{202f}'])
        .strip_prefix("(0)")
        .filter(|_| (1..=3).contains(&code))
        .unwrap_or(rest);
    let digits: String = country
        .chars()
        .chain(national.chars())
        .filter(|c| !" ().\u{a0}\u{202f}\u{2010}\u{2011}-".contains(*c))
        .collect();
    let valid = digits.bytes().all(|b| b.is_ascii_digit())
        && match digits.as_bytes().first() {
            Some(b'1') => digits.len() == 11,
            Some(b'2'..=b'9') => (8..=15).contains(&digits.len()),
            _ => false,
        };
    valid.then(|| format!("+{digits}"))
}

/// Removes an optional `iMessage;-;` and then one optional scheme, ignoring case.
fn strip_prefixes<'a>(raw: &'a str, schemes: &[&str]) -> &'a str {
    let strip = |value: &'a str, prefix: &str| match value.get(..prefix.len()) {
        Some(head) if head.eq_ignore_ascii_case(prefix) => Some(&value[prefix.len()..]),
        _ => None,
    };
    let value = strip(raw, "imessage;-;").unwrap_or(raw);
    schemes
        .iter()
        .find_map(|scheme| strip(value, scheme))
        .unwrap_or(value)
}
