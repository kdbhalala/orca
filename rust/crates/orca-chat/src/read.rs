//! Committed pages, the state of one chat and the list of chats. Never a whole chat.
use crate::{Error, Journal};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

pub const MAX_PAGE: usize = 200;
/// A page stops at this many stored bytes, after at least one item.
const PAGE_BYTES: usize = 1024 * 1024;
/// An item above this is sent with its long strings cut.
const ITEM_BYTES: usize = 256 * 1024;
const CUT: usize = 16 * 1024;
const MAX_CHANGES: usize = 500;

/// The oldest item of a page; the next page is older than it.
#[derive(Debug, Clone, Copy)]
pub struct Cursor {
    sequence: i64,
    ordinal: i64,
}

impl std::str::FromStr for Cursor {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, ()> {
        let (a, b) = s.split_once(':').ok_or(())?;
        Ok(Self {
            sequence: a.parse().map_err(drop)?,
            ordinal: b.parse().map_err(drop)?,
        })
    }
}

fn cut(value: &mut Value) {
    match value {
        Value::String(s) if s.len() > CUT => {
            let mut at = CUT;
            while !s.is_char_boundary(at) {
                at -= 1;
            }
            s.truncate(at);
            s.push('…');
        }
        Value::Array(list) => list.iter_mut().for_each(cut),
        Value::Object(map) => map.values_mut().for_each(cut),
        _ => {}
    }
}

fn wire(payload: &str) -> Option<Value> {
    let mut item: Value = serde_json::from_str(payload).ok()?;
    if payload.len() > ITEM_BYTES {
        cut(&mut item["body"]);
        item["truncated"] = json!(true);
        // Many short strings survive the cut: the body is then not sent at all.
        if item.to_string().len() > ITEM_BYTES {
            item["body"] = json!({"kind": "status", "tone": "info",
                "text": "This item is too large to show."});
        }
    }
    Some(item)
}

struct Head {
    epoch: String,
    sequence: i64,
    activity: i64,
}

fn head(conn: &Connection, session: &str) -> rusqlite::Result<Option<Head>> {
    conn.query_row(
        "SELECT epoch,last_sequence,last_activity_at FROM journal_chat_state
         WHERE session_id=?1 AND epoch IS NOT NULL",
        [session],
        |r| {
            Ok(Head {
                epoch: r.get(0)?,
                sequence: r.get(1)?,
                activity: r.get(2)?,
            })
        },
    )
    .optional()
}

impl Journal {
    async fn snapshot<T: Send + 'static>(
        &self,
        session: &str,
        read: impl FnOnce(&Connection, &str, Head) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, Error> {
        let session = session.to_owned();
        let out = self
            .inner
            .db
            .read(move |conn| {
                // One transaction: the head and the rows belong together.
                let tx = conn.unchecked_transaction()?;
                Ok(match head(&tx, &session)? {
                    Some(head) => Some(read(&tx, &session, head)?),
                    None => None,
                })
            })
            .await?;
        out.ok_or(Error::Unknown)
    }

    /// Items older than `before`, returned oldest first. Follow from `headSequence` to stay live.
    pub async fn history(
        &self,
        session: &str,
        before: Option<Cursor>,
        limit: usize,
    ) -> Result<Value, Error> {
        let limit = limit.clamp(1, MAX_PAGE);
        self.snapshot(session, move |conn, session, head| {
            let before = before.unwrap_or(Cursor {
                sequence: i64::MAX,
                ordinal: i64::MAX,
            });
            let mut query = conn.prepare_cached(
                "SELECT sequence,ordinal,payload_json FROM journal_items
                 INDEXED BY journal_items_visible_position
                 WHERE session_id=?1 AND epoch=?2 AND hidden=0
                   AND (sequence,sequence_index,ordinal)<(?3,0,?4)
                 ORDER BY sequence DESC,sequence_index DESC,ordinal DESC LIMIT ?5",
            )?;
            let mut rows = query.query(params![
                session,
                head.epoch,
                before.sequence,
                before.ordinal,
                limit as i64 + 1
            ])?;
            let (mut items, mut bytes, mut oldest, mut more) = (Vec::new(), 0, None, false);
            while let Some(row) = rows.next()? {
                let payload = row.get_ref(2)?.as_str()?;
                bytes += payload.len().min(ITEM_BYTES);
                if items.len() == limit || (bytes > PAGE_BYTES && !items.is_empty()) {
                    more = true;
                    break;
                }
                items.extend(wire(payload));
                oldest = Some((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?));
            }
            items.reverse();
            let cursor = oldest.filter(|_| more).map(|(s, o)| format!("{s}:{o}"));
            Ok(
                json!({"items": items, "cursor": cursor, "epoch": head.epoch,
                "headSequence": head.sequence}),
            )
        })
        .await
    }

    /// The newest turn and everything still open.
    pub async fn state(&self, session: &str) -> Result<Value, Error> {
        self.snapshot(session, |conn, session, head| {
            let turn = conn
                .query_row(
                    "SELECT payload_json FROM journal_items INDEXED BY journal_items_turn_marker
                     WHERE session_id=?1 AND epoch=?2 AND hidden=0 AND turn_marker=1
                     ORDER BY sequence DESC,sequence_index DESC,ordinal DESC LIMIT 1",
                    [session, &head.epoch],
                    |r| r.get::<_, String>(0),
                )
                .optional()?;
            let mut query = conn.prepare_cached(
                "SELECT payload_json FROM journal_items INDEXED BY journal_items_unsettled
                 WHERE session_id=?1 AND epoch=?2 AND hidden=0
                   AND (lifecycle_state IN ('running','pending') OR live_work=1)
                 ORDER BY ordinal LIMIT ?3",
            )?;
            let mut rows = query.query(params![session, head.epoch, MAX_PAGE as i64])?;
            let (mut open, mut bytes) = (Vec::new(), 0);
            while let Some(row) = rows.next()?
                && bytes <= PAGE_BYTES
            {
                let payload = row.get_ref(0)?.as_str()?;
                bytes += payload.len().min(ITEM_BYTES);
                open.extend(wire(payload));
            }
            Ok(json!({"sessionId": session, "epoch": head.epoch,
                "headSequence": head.sequence, "lastActivityAt": head.activity,
                "turn": turn.as_deref().and_then(wire), "open": open}))
        })
        .await
    }

    /// Current form of every item written after `after`. An item can repeat: keep its newest revision.
    pub async fn changes(&self, session: &str, after: i64) -> Result<Value, Error> {
        self.snapshot(session, move |conn, session, head| {
            let events: Vec<(i64, String)> = conn
                .prepare_cached(
                    "SELECT sequence,changes_json FROM journal_events
                     WHERE session_id=?1 AND epoch=?2 AND sequence>?3 ORDER BY sequence LIMIT ?4",
                )?
                .query_map(
                    params![session, head.epoch, after, MAX_CHANGES as i64],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?
                .collect::<rusqlite::Result<_>>()?;
            let mut read = conn.prepare_cached(
                "SELECT payload_json FROM journal_items WHERE session_id=?1 AND epoch=?2 AND item_id=?3",
            )?;
            let mut seen = std::collections::HashSet::new();
            let (mut items, mut bytes, mut reached) = (Vec::new(), 0, after);
            for (sequence, changes) in &events {
                if bytes > PAGE_BYTES {
                    break;
                }
                let changes: Value = serde_json::from_str(changes).unwrap_or_default();
                for id in changes["items"].as_array().into_iter().flatten() {
                    let Some(id) = id["itemId"].as_str().filter(|id| seen.insert(id.to_string()))
                    else {
                        continue;
                    };
                    let payload = read
                        .query_row(params![session, head.epoch, id], |r| r.get::<_, String>(0))
                        .optional()?;
                    if let Some(payload) = payload {
                        bytes += payload.len().min(ITEM_BYTES);
                        items.extend(wire(&payload));
                    }
                }
                reached = *sequence;
            }
            Ok(json!({"items": items, "sequence": reached,
                "more": reached < head.sequence && !events.is_empty()}))
        })
        .await
    }

    /// Newest activity first. `workspace` filters.
    pub async fn chats(&self, workspace: Option<String>) -> Result<Value, Error> {
        let chats = self
            .inner
            .db
            .read(move |conn| {
                let mut query = conn.prepare_cached(
                    "SELECT s.session_id,s.workspace_id,s.last_activity_at,s.last_sequence,m.value
                     FROM journal_chat_state s
                     LEFT JOIN agent_session_store_meta m ON m.key='orcad.chat.'||s.session_id
                     WHERE s.last_sequence>0 AND s.epoch IS NOT NULL AND (?1 IS NULL OR s.workspace_id=?1)
                     ORDER BY s.last_activity_at DESC LIMIT ?2",
                )?;
                let chats = query
                    .query_map(params![workspace, MAX_PAGE as i64], |r| {
                        let meta: Option<Value> = r
                            .get::<_, Option<String>>(4)?
                            .and_then(|m| serde_json::from_str(&m).ok());
                        Ok(json!({"sessionId": r.get::<_, String>(0)?,
                            "workspaceId": r.get::<_, String>(1)?,
                            "lastActivityAt": r.get::<_, i64>(2)?,
                            "headSequence": r.get::<_, i64>(3)?,
                            "cwd": meta.map(|m| m["cwd"].clone())}))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(chats)
            })
            .await?;
        Ok(json!({"chats": chats}))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_item_of_many_small_strings_stays_bounded() {
        let item = serde_json::json!({"body": {"kind": "tool-call",
            "input": vec!["x".repeat(100); 4000]}});
        let sent = super::wire(&item.to_string()).unwrap();
        assert!(sent.to_string().len() <= super::ITEM_BYTES);
    }
}
