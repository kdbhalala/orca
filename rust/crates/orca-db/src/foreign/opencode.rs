//! OpenCode's session database. Ports session-scanner-opencode-sqlite-list.ts,
//! session-scanner-opencode2-sqlite-list.ts and the OpenCode foreign-sqlite readers.
//! An unknown or absent schema reads as empty, because OpenCode changes it between releases.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params_from_iter};
use serde_json::Value;
use url::Url;

use super::{Env, ForeignError, Result, Secret, columns, integer, number, read_database, text};

// ponytail: a live WAL copies the whole store per read, instant on reflink filesystems only. If
// polling a large store on ext4 or NTFS costs too much, cache the copy by file state.
const MAX_COPY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Keeps each IN list well under SQLite's bound-parameter limit.
const ID_LOOKUP_CHUNK: usize = 500;
/// A reset further away than this is not one a person waits for.
const MAX_RESET_WAIT_MS: i64 = 31 * 24 * 60 * 60 * 1000;
/// OpenCode's own credential order (packages/core/src/credential.ts).
const CREDENTIAL_SQL: &str = "SELECT value FROM credential WHERE integration_id = ?
    ORDER BY active DESC, time_created DESC, id DESC LIMIT 8";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Generation {
    /// The `session` table.
    V1,
    /// The `session_v2` table, in the same file or in a beta channel's own file.
    V2,
}

impl Generation {
    const fn table(self) -> &'static str {
        match self {
            Self::V1 => "session",
            Self::V2 => "session_v2",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionListing {
    pub id: String,
    pub directory: Option<String>,
    /// `time_updated`, or `time_created` for a session never updated.
    pub modified_ms: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub id: String,
    pub title: Option<String>,
    pub directory: Option<String>,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub tokens_input: i64,
    pub tokens_output: i64,
    pub tokens_reasoning: i64,
    pub tokens_cache_read: i64,
    pub tokens_cache_write: i64,
    pub cost: f64,
    pub message_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinderSession {
    pub id: String,
    pub directory: String,
    pub created_ms: i64,
    pub parent_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptFailure {
    pub input_id: String,
    pub kind: String,
    pub message: String,
    pub status: Option<i64>,
    pub resets_at: Option<i64>,
    pub response_kind: Option<String>,
    pub response_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoCredential {
    /// A `/connect` Go key.
    Go { key: Secret<String> },
    /// The OpenCode Console sign-in, scoped by org.
    Console { key: Secret<String>, org_id: String },
}

pub fn data_directory(home: &Path, env: Env<'_>) -> PathBuf {
    match trimmed_env(env, "XDG_DATA_HOME") {
        Some(data) => PathBuf::from(data).join("opencode"),
        None => home.join(".local").join("share").join("opencode"),
    }
}

/// The databases to read: only the `OPENCODE_DB` one when set, else every channel's file.
pub fn databases(home: &Path, env: Env<'_>) -> Result<Vec<PathBuf>> {
    let directory = data_directory(home, env);
    if let Some(selected) = trimmed_env(env, "OPENCODE_DB") {
        // `join` keeps an absolute selection as it is.
        let path = directory.join(&selected);
        return Ok(if selected != ":memory:" && path.is_file() {
            vec![path]
        } else {
            Vec::new()
        });
    }
    databases_in(&directory)
}

/// Also takes a WSL distro's data directory as a UNC path (T34).
pub fn databases_in(directory: &Path) -> Result<Vec<PathBuf>> {
    let entries = match directory.read_dir() {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.map_err(ForeignError::Io)?,
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(ForeignError::Io)?;
        if is_database_name(&entry.file_name()) && entry.file_type().is_ok_and(|t| t.is_file()) {
            paths.push(entry.path());
        }
    }
    paths.sort();
    Ok(paths)
}

/// Root, unarchived sessions, newest first.
pub fn list_sessions(
    path: &Path,
    generation: Generation,
    limit: Option<u32>,
) -> Result<Vec<SessionListing>> {
    read_database(path, MAX_COPY_BYTES, |conn| {
        if !has_sessions(conn, generation)? {
            return Ok(Vec::new());
        }
        let known = columns(conn, generation.table())?;
        let mut filters = String::new();
        for column in ["parent_id", "time_archived"] {
            if known.contains(column) {
                filters += &format!(" AND {column} IS NULL");
            }
        }
        let mut imported_at = None;
        if generation == Generation::V1 {
            if has_sessions(conn, Generation::V2)? {
                filters +=
                    " AND NOT EXISTS (SELECT 1 FROM session_v2 WHERE session_v2.id = session.id)";
            }
            // The import leaves V1 rows behind, so a deleted V2 session would return as its stale
            // copy. Rows 1.x wrote after the import exist only here and stay listed.
            imported_at = v1_import_completed_at(conn)?;
        }
        let sql = format!(
            "SELECT id, {directory} AS directory,
                    CASE WHEN time_updated > 0 THEN time_updated ELSE time_created END AS modified
             FROM {table}
             WHERE (?1 IS NULL OR time_created > ?1 OR time_updated > ?1) {filters}
             ORDER BY modified DESC LIMIT ?2",
            directory = if known.contains("directory") {
                "directory"
            } else {
                "NULL"
            },
            table = generation.table(),
        );
        let mut stmt = conn.prepare(&sql)?;
        // SQLite reads a negative LIMIT as none.
        let mut rows = stmt.query((imported_at, limit.map_or(-1, i64::from)))?;
        let mut sessions = Vec::new();
        while let Some(row) = rows.next()? {
            if let (Some(id), Some(modified_ms)) = (text(row, "id")?, integer(row, "modified")?) {
                sessions.push(SessionListing {
                    id,
                    directory: text(row, "directory")?,
                    modified_ms,
                });
            }
        }
        Ok(sessions)
    })
}

/// One V1 session's metadata. Previews and prompts belong to the vault scanner (T48).
pub fn read_session(path: &Path, session_id: &str) -> Result<Option<Session>> {
    read_database(path, MAX_COPY_BYTES, |conn| {
        if !has_sessions(conn, Generation::V1)? {
            return Ok(None);
        }
        let known = columns(conn, "session")?;
        let mut select = String::from("SELECT id, time_created, time_updated");
        for column in [
            "title",
            "directory",
            "model",
            "agent",
            "tokens_input",
            "tokens_output",
            "tokens_reasoning",
            "tokens_cache_read",
            "tokens_cache_write",
            "cost",
        ] {
            let source = if known.contains(column) {
                column
            } else {
                "NULL"
            };
            select += &format!(", {source} AS {column}");
        }
        let messages = columns(conn, "message")?;
        select += if messages.contains("session_id") && messages.contains("data") {
            ", (SELECT count(*) FROM message m WHERE m.session_id = session.id
                AND CASE WHEN json_valid(m.data) THEN json_extract(m.data, '$.role') END
                    IN ('user', 'assistant')) AS messages"
        } else {
            ", 0 AS messages"
        };
        let session = conn
            .query_row(
                &format!("{select} FROM session WHERE id = ? LIMIT 1"),
                [session_id],
                |row| {
                    let count = |column| integer(row, column).map(Option::unwrap_or_default);
                    Ok(Session {
                        id: session_id.to_owned(),
                        title: text(row, "title")?,
                        directory: text(row, "directory")?,
                        created_ms: count("time_created")?,
                        updated_ms: count("time_updated")?,
                        model: text(row, "model")?.and_then(|json| model_id(&json)),
                        agent: text(row, "agent")?,
                        tokens_input: count("tokens_input")?,
                        tokens_output: count("tokens_output")?,
                        tokens_reasoning: count("tokens_reasoning")?,
                        tokens_cache_read: count("tokens_cache_read")?,
                        tokens_cache_write: count("tokens_cache_write")?,
                        cost: number(row, "cost")?.unwrap_or(0.0),
                        message_count: count("messages")?,
                    })
                },
            )
            .optional()?;
        Ok(session)
    })
}

/// Which of `ids` the store holds, archived and child sessions included.
pub fn stored_session_ids(path: &Path, ids: &[String]) -> Result<HashSet<String>> {
    // Beta V2 files can carry an unused V1 table.
    let v2_only = path.file_name().is_some_and(|name| {
        name.eq_ignore_ascii_case("opencode-next.db")
            || name.eq_ignore_ascii_case("opencode-local.db")
    });
    read_database(path, MAX_COPY_BYTES, |conn| {
        let mut stored = HashSet::new();
        for generation in [Generation::V1, Generation::V2] {
            if (v2_only && generation == Generation::V1) || !has_sessions(conn, generation)? {
                continue;
            }
            for chunk in ids.chunks(ID_LOOKUP_CHUNK) {
                let marks = vec!["?"; chunk.len()].join(",");
                let table = generation.table();
                let mut stmt =
                    conn.prepare(&format!("SELECT id FROM {table} WHERE id IN ({marks})"))?;
                let found = stmt.query_map(params_from_iter(chunk), |row| row.get(0))?;
                stored.extend(found.collect::<rusqlite::Result<Vec<String>>>()?);
            }
        }
        Ok(stored)
    })
}

/// Up to 500 sessions created after the cursor. The id breaks ties within one millisecond.
/// V2 sessions are left out: their own posts already name the pane.
pub fn binder_sessions(path: &Path, after_ms: i64, after_id: &str) -> Result<Vec<BinderSession>> {
    let read = read_database(path, MAX_COPY_BYTES, |conn| {
        let known = columns(conn, "session")?;
        if !known.contains("directory") || !known.contains("time_created") {
            return Ok(Vec::new());
        }
        let parent = if known.contains("parent_id") {
            "parent_id"
        } else {
            "NULL"
        };
        let mut stmt = conn.prepare(&format!(
            "SELECT id, directory, time_created, {parent} AS parent_id FROM session
             WHERE time_created > ?1 OR (time_created = ?1 AND id > ?2)
             ORDER BY time_created, id LIMIT 500"
        ))?;
        let mut rows = stmt.query((after_ms, after_id))?;
        let mut sessions = Vec::new();
        while let Some(row) = rows.next()? {
            if let (Some(id), Some(directory), Some(created_ms)) = (
                text(row, "id")?,
                text(row, "directory")?,
                integer(row, "time_created")?,
            ) {
                sessions.push(BinderSession {
                    id,
                    directory,
                    created_ms,
                    parent_id: text(row, "parent_id")?,
                });
            }
        }
        Ok(sessions)
    });
    match read {
        Err(ForeignError::NotFound) => Ok(Vec::new()),
        read => read,
    }
}

/// The error that ended the newest turn, if both its prompt and outcome fall in the window. An
/// earlier turn's failure is never returned.
pub fn prompt_failure(
    path: &Path,
    session_id: &str,
    started_ms: i64,
    failed_ms: i64,
) -> Result<Option<PromptFailure>> {
    read_database(path, MAX_COPY_BYTES, |conn| {
        let known = columns(conn, "session_message")?;
        if !["id", "session_id", "seq", "type", "data", "time_created"]
            .iter()
            .all(|column| known.contains(*column))
        {
            return Ok(None);
        }
        let failure = conn
            .query_row(
                "WITH input AS (
                   SELECT id AS input_id, seq AS input_seq, time_created AS input_created
                   FROM session_message WHERE session_id = ?1 AND type = 'user'
                   ORDER BY seq DESC LIMIT 1
                 ), outcome AS (
                   SELECT seq, time_created AS created,
                          CASE WHEN json_valid(data) THEN data ELSE '{}' END AS data
                   FROM session_message WHERE session_id = ?1 AND type IN ('assistant', 'idle')
                   ORDER BY seq DESC LIMIT 1
                 ) SELECT input_id, created,
                   substr(json_extract(data, '$.error.type'), 1, 128) AS kind,
                   substr(json_extract(data, '$.error.message'), 1, 4096) AS message,
                   json_extract(data, '$.error.status') AS status,
                   json_extract(data, '$.error.retryAfterMs') AS retry_after,
                   substr(json_extract(data, '$.error.response.body'), 1, 16384) AS response
                 FROM outcome, input
                 WHERE input_seq < seq AND input_created BETWEEN ?2 AND ?3
                   AND created BETWEEN ?2 AND ?3",
                (session_id, started_ms, failed_ms),
                |row| {
                    let (Some(input_id), Some(kind), Some(message), Some(created)) = (
                        text(row, "input_id")?.filter(|id| !id.is_empty() && id.len() <= 256),
                        text(row, "kind")?.filter(|kind| !kind.is_empty()),
                        text(row, "message")?.filter(|message| !message.is_empty()),
                        integer(row, "created")?,
                    ) else {
                        return Ok(None);
                    };
                    let status = integer(row, "status")?;
                    if status.is_some_and(|status| !(100..=599).contains(&status)) {
                        return Ok(None);
                    }
                    let (response_kind, response_message) = text(row, "response")?
                        .and_then(|body| response_error(&body))
                        .unzip();
                    Ok(Some(PromptFailure {
                        input_id,
                        kind,
                        message,
                        status,
                        resets_at: integer(row, "retry_after")?
                            .filter(|retry| *retry >= 0)
                            .map(|retry| created.saturating_add(retry))
                            .filter(|at| {
                                *at > 0 && at.saturating_sub(failed_ms) <= MAX_RESET_WAIT_MS
                            }),
                        response_kind,
                        response_message: response_message.flatten(),
                    }))
                },
            )
            .optional()?;
        Ok(failure.flatten())
    })
}

/// A `/connect` Go key wins; otherwise the active OpenCode Console sign-in. An expired sign-in is
/// absent: only OpenCode may refresh it, because a refresh rotates its login.
pub fn go_credential(path: &Path, now_ms: i64) -> Result<Option<GoCredential>> {
    read_database(path, MAX_COPY_BYTES, |conn| {
        if columns(conn, "credential")?.is_empty() {
            return Ok(None);
        }
        let mut stmt = conn.prepare(CREDENTIAL_SQL)?;
        let mut values = |integration: &str| -> Result<Vec<Option<Value>>> {
            let rows = stmt.query_map([integration], |row| text(row, "value"))?;
            // A parse failure is dropped here, because its message could quote the credential.
            rows.map(|json| Ok(json?.and_then(|json| serde_json::from_str(&json).ok())))
                .collect()
        };
        let go = values("opencode-go")?
            .into_iter()
            .flatten()
            .find_map(|value| {
                (value["type"] == "key")
                    .then(|| header_token(&value["key"]))
                    .flatten()
            });
        if let Some(key) = go {
            return Ok(Some(GoCredential::Go { key }));
        }
        // Only the first row is OpenCode's active connection.
        let login = values("opencode")?.into_iter().next().flatten();
        Ok(login.and_then(|login| console_credential(&login, now_ms)))
    })
}

fn console_credential(value: &Value, now_ms: i64) -> Option<GoCredential> {
    let token = match value["type"].as_str()? {
        "oauth" => {
            // 0 means the issuer gave no lifetime.
            let expires = value["expires"].as_f64().unwrap_or(0.0);
            if expires != 0.0 && expires <= now_ms as f64 {
                return None;
            }
            &value["access"]
        }
        "key" => &value["key"],
        _ => return None,
    };
    let metadata = &value["metadata"];
    // The usage URL is fixed on opencode.ai; never send it a token another console minted.
    if let Some(server) = metadata.get("server") {
        let url = Url::parse(server.as_str()?).ok()?;
        if url.scheme() != "https"
            || url.port().is_some()
            || !matches!(url.host_str(), Some("opencode.ai" | "console.opencode.ai"))
        {
            return None;
        }
    }
    let org_id = metadata["orgID"].as_str()?.trim();
    let valid_org = (1..=256).contains(&org_id.len())
        && org_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    Some(GoCredential::Console {
        key: header_token(token)?,
        org_id: valid_org.then(|| org_id.to_owned())?,
    })
}

/// Tokens become HTTP header text, so only visible ASCII passes.
fn header_token(value: &Value) -> Option<Secret<String>> {
    let token = value.as_str()?.trim();
    ((1..=4096).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_graphic()))
        .then(|| Secret(token.to_owned()))
}

fn response_error(body: &str) -> Option<(String, Option<String>)> {
    let body: Value = serde_json::from_str(body).ok()?;
    let bounded = |value: &Value, max| {
        value
            .as_str()
            .filter(|text| text.chars().count() <= max)
            .map(str::to_owned)
    };
    let error = &body["error"];
    let message = match error.get("message") {
        Some(message) => Some(bounded(message, 4096)?),
        None => None,
    };
    Some((bounded(&error["type"], 128)?, message))
}

/// Accepts the current `id` and the older `modelID` spelling.
fn model_id(json: &str) -> Option<String> {
    let model: Value = serde_json::from_str(json).ok()?;
    ["id", "modelID"].iter().find_map(|key| {
        let id = model[key].as_str()?.trim();
        (!id.is_empty()).then(|| id.to_owned())
    })
}

fn has_sessions(conn: &Connection, generation: Generation) -> Result<bool> {
    let known = columns(conn, generation.table())?;
    Ok(known.contains("time_created") && known.contains("time_updated"))
}

fn v1_import_completed_at(conn: &Connection) -> Result<Option<i64>> {
    let known = columns(conn, "kv")?;
    if !["key", "value", "time_updated"]
        .iter()
        .all(|column| known.contains(*column))
    {
        return Ok(None);
    }
    let row = conn
        .query_row(
            "SELECT value, time_updated FROM kv WHERE key = 'migration.v1-v2' LIMIT 1",
            [],
            |row| Ok((text(row, "value")?, integer(row, "time_updated")?)),
        )
        .optional()?;
    let Some((Some(json), at)) = row else {
        return Ok(None);
    };
    let completed =
        serde_json::from_str::<Value>(&json).is_ok_and(|state| state["phase"] == "completed");
    Ok(at.filter(|_| completed))
}

fn is_database_name(name: &OsStr) -> bool {
    let Some(stem) = name.to_str().and_then(|name| name.strip_suffix(".db")) else {
        return false;
    };
    stem == "opencode"
        || stem.strip_prefix("opencode-").is_some_and(|channel| {
            !channel.is_empty()
                && channel
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        })
}

fn trimmed_env(env: Env<'_>, name: &str) -> Option<String> {
    let value = env(name)?.to_str()?.trim().to_owned();
    (!value.is_empty()).then_some(value)
}
