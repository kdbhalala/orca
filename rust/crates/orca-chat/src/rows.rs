//! One item revision as today's writer stores it, and the repair after a crash.
use crate::translate::{Place, Put};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};

/// orcad is the only writer, so one owner fence is enough.
const FENCE: i64 = 1;

struct Head {
    epoch: String,
    sequence: i64,
    ordinal: i64,
}

fn head(tx: &Transaction<'_>, session: &str) -> rusqlite::Result<Head> {
    let (epoch, sequence): (String, i64) = tx
        .prepare_cached(
            "SELECT epoch,last_sequence FROM journal_chat_state WHERE session_id=?1 AND epoch IS NOT NULL",
        )?
        .query_row([session], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let ordinal = tx
        .prepare_cached(
            "SELECT COALESCE(MAX(ordinal),0) FROM journal_items WHERE session_id=?1 AND epoch=?2",
        )?
        .query_row(params![session, epoch], |r| r.get(0))?;
    Ok(Head {
        epoch,
        sequence,
        ordinal,
    })
}

pub fn register(tx: &Transaction<'_>, session: &str, workspace: &str) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "INSERT INTO journal_chat_state(session_id,workspace_id,epoch) VALUES(?1,?2,?3)
         ON CONFLICT(session_id) DO UPDATE SET epoch=COALESCE(epoch,excluded.epoch)",
    )?
    .execute(params![
        session,
        workspace,
        uuid::Uuid::new_v4().to_string()
    ])?;
    Ok(())
}

/// Writes the items of one chat in order, and one event for each, as today.
pub fn apply<'a>(
    tx: &Transaction<'_>,
    session: &str,
    puts: impl Iterator<Item = &'a Put>,
    now: i64,
) -> rusqlite::Result<()> {
    let mut head = head(tx, session)?;
    let mut activity = false;
    for put in puts {
        write(tx, session, &mut head, put, now)?;
        activity |= put.body["role"] != "user";
    }
    tx.prepare_cached(
        "UPDATE journal_chat_state SET last_sequence=?2,last_activity_at=?3,highest_fence=?4 WHERE session_id=?1",
    )?
    .execute(params![session, head.sequence, now, FENCE])?;
    if activity {
        tx.prepare_cached(
            "INSERT INTO journal_provider_activity(session_id,epoch,fence,last_activity_at)
             VALUES(?1,?2,?3,?4) ON CONFLICT(session_id,epoch,fence)
             DO UPDATE SET last_activity_at=MAX(last_activity_at,excluded.last_activity_at)",
        )?
        .execute(params![session, head.epoch, FENCE, now])?;
    }
    Ok(())
}

fn placed(place: &Place, out: &mut Map<String, Value>) {
    out.insert(
        "turnScope".into(),
        place.turn.as_ref().map_or_else(
            || json!({"kind": "thread"}),
            |t| json!({"kind": "turn", "turnItemId": t}),
        ),
    );
    if let Some((agent, parent)) = &place.agent {
        out.insert("agentId".into(), json!(agent));
        out.insert("providerParentRef".into(), json!(parent));
        out.insert("producerKind".into(), json!("agent"));
    }
}

fn write(
    tx: &Transaction<'_>,
    session: &str,
    head: &mut Head,
    put: &Put,
    now: i64,
) -> rusqlite::Result<()> {
    let previous: Option<(i64, i64, i64, String, String)> = tx
        .prepare_cached(
            "SELECT revision,ordinal,sequence,placement_json,
               CASE WHEN kind='tool-call' THEN payload_json ELSE '' END
             FROM journal_items WHERE session_id=?1 AND epoch=?2 AND item_id=?3",
        )?
        .query_row(params![session, head.epoch, put.id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .optional()?;
    head.sequence += 1;
    let mut body = put.body.clone();
    let (revision, ordinal, sequence, old) = match previous {
        Some((revision, ordinal, sequence, placement, payload)) => {
            // A call from before a restart keeps the name and input it was saved with.
            if body["name"] == "tool"
                && body["input"].is_null()
                && let Ok(saved) = serde_json::from_str::<Value>(&payload)
                && saved["body"]["name"].is_string()
            {
                body["name"] = saved["body"]["name"].clone();
                body["input"] = saved["body"]["input"].clone();
            }
            let old: Map<String, Value> = serde_json::from_str(&placement).unwrap_or_default();
            (revision + 1, ordinal, sequence, Some(old))
        }
        None => {
            head.ordinal += 1;
            (1, head.ordinal, head.sequence, None)
        }
    };
    let mut item = Map::new();
    item.insert("itemId".into(), json!(put.id));
    item.insert("revision".into(), json!(revision));
    item.insert("body".into(), body);
    item.insert("sequence".into(), json!(sequence));
    // Creation fixes the time, the turn and the producer.
    match &old {
        Some(old) => {
            for key in [
                "observedAt",
                "turnScope",
                "agentId",
                "providerParentRef",
                "producerKind",
            ] {
                if let Some(value) = old.get(key) {
                    item.insert(key.into(), value.clone());
                }
            }
        }
        None => {
            item.insert("observedAt".into(), json!(put.at));
            placed(&put.place, &mut item);
        }
    }
    let item = Value::Object(item);
    let mut placement = item.clone();
    if let Some(map) = placement.as_object_mut() {
        map.shift_remove("body");
    }
    let body = &item["body"];
    let kind = body["kind"].as_str().unwrap_or_default();
    let role = body["role"].as_str();
    let turn = (kind == "turn").then_some(body);
    let scope = &item["turnScope"];
    let agent = item["agentId"].as_str();
    let root = agent.is_none();
    let lifecycle = match kind {
        "turn" | "tool-call" => body["state"].as_str(),
        "approval" | "question" => body["resolution"]["state"].as_str(),
        "message" => body["state"].as_str(),
        _ => None,
    };
    let prose = role == Some("assistant")
        && body["blocks"].as_array().is_some_and(|b| {
            b.iter()
                .any(|b| b["text"].as_str().is_some_and(|t| !t.trim().is_empty()))
        });
    tx.prepare_cached(
        "INSERT INTO journal_items(session_id,epoch,item_id,ordinal,revision,sequence,sequence_index,
           owner_fence,root,turn_marker,turn_item_id,kind,message_role,turn_id,opener_item_id,
           producer_agent_id,producer_attempt,producer_parent_ref,prompt,signed_out,lifecycle_state,turn_completed_at,
           assistant_prose,turn_scope_kind,provider_turn_id,payload_json,placement_json)
         VALUES(?1,?2,?3,?4,?5,?6,0,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?25,?17,?18,?19,?20,?21,?22,?13,?23,?24)
         ON CONFLICT(session_id,epoch,item_id) DO UPDATE SET revision=excluded.revision,
           kind=excluded.kind,message_role=excluded.message_role,signed_out=excluded.signed_out,
           lifecycle_state=excluded.lifecycle_state,turn_completed_at=excluded.turn_completed_at,
           assistant_prose=excluded.assistant_prose,payload_json=excluded.payload_json,
           placement_json=excluded.placement_json",
    )?
    .execute(params![
        session,
        head.epoch,
        put.id,
        ordinal,
        revision,
        sequence,
        FENCE,
        root,
        turn.is_some(),
        scope["turnItemId"].as_str(),
        kind,
        role,
        turn.and_then(|t| t["turnId"].as_str()),
        turn.and_then(|t| t["userItemId"].as_str()),
        agent,
        agent.map(|_| 1),
        root && role == Some("user"),
        body["failure"]["kind"] == "notSignedIn",
        lifecycle,
        turn.and_then(|t| t["completedAt"].as_i64()),
        prose,
        scope["kind"].as_str(),
        item.to_string(),
        placement.to_string(),
        item["providerParentRef"].as_str(),
    ])?;
    let changes = json!({"items": [{"itemId": put.id, "revision": revision,
        "sequence": sequence, "sequenceIndex": 0}], "submissions": [], "cards": []});
    tx.prepare_cached(
        "INSERT INTO journal_events(session_id,epoch,sequence,saved_at,changes_json) VALUES(?1,?2,?3,?4,?5)",
    )?
    .execute(params![session, head.epoch, head.sequence, now, changes.to_string()])?;
    Ok(())
}

/// What a killed daemon left running: turns and calls are interrupted, asks go unanswered.
pub fn recover(tx: &Transaction<'_>, now: i64) -> rusqlite::Result<usize> {
    let rows: Vec<(String, String)> = tx
        .prepare(
            "SELECT i.session_id,i.payload_json FROM journal_items i INDEXED BY journal_items_unsettled
             JOIN agent_session_store_meta m ON m.key='orcad.chat.'||i.session_id
             WHERE i.hidden=0 AND (i.lifecycle_state IN ('running','pending') OR i.live_work=1)
               AND i.epoch=(SELECT epoch FROM journal_chat_state s WHERE s.session_id=i.session_id)
             ORDER BY i.session_id,i.ordinal",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let count = rows.len();
    for (session, payload) in rows {
        let Ok(mut item) = serde_json::from_str::<Value>(&payload) else {
            continue;
        };
        let body = &mut item["body"];
        match body["kind"].as_str() {
            Some("turn") => {
                body["state"] = json!("interrupted");
                body["completedAt"] = json!(now);
            }
            Some("tool-call") => {
                body["state"] = json!("failed");
                body["endedAs"] = json!("interrupted");
            }
            Some("approval" | "question") => {
                body["resolution"] = json!({"state": "cancelled", "selectedOptionId": null,
                    "resolvedBy": null, "resolvedAt": null, "cancelCause": "restarted"});
            }
            _ => body["state"] = json!("completed"),
        }
        let put = Put {
            id: item["itemId"].as_str().unwrap_or_default().to_owned(),
            body: item["body"].take(),
            place: Place::default(),
            at: now,
        };
        apply(tx, &session, std::iter::once(&put), now)?;
    }
    Ok(count)
}
