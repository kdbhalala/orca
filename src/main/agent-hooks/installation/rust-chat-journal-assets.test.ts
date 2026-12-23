// The Rust daemon writes the same chat journal file as this app. This pins its schema and the rows
// a recorded Claude session stores. Regenerate with:
// ORCA_UPDATE_RUST_JOURNAL_ASSETS=1 pnpm test <this file>
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import { buildJournalDeferredIndexes } from '../../native-chat/agent-session-journal/database/journal-deferred-indexes'
import { openJournalDomainDatabase } from '../../native-chat/agent-session-journal/database/journal-domain-database'
import { runJournalTransaction } from '../../native-chat/agent-session-journal/database/journal-database'
import { applyJournalDomainItem } from '../../native-chat/agent-session-journal/journal-domain-item'
import { createClaudeJournalTranslator } from '../../claude/structured/journal/claude-structured-journal-translation'

const ASSETS = join(__dirname, '../../../../rust/crates/orca-chat/assets')
const FIXTURES = join(__dirname, '../../claude/__fixtures__')
const SCENARIOS = {
  fold: join(FIXTURES, 'claude-adapter-capture-fold.jsonl'),
  'early-steer': join(FIXTURES, 'claude-adapter-capture-early-steer.jsonl'),
  miss: join(FIXTURES, 'claude-adapter-capture-miss.jsonl'),
  'interrupt-lost': join(FIXTURES, 'claude-lifecycle-capture-interrupt-lost.jsonl'),
  'auth-failed': join(FIXTURES, 'claude-lifecycle-capture-auth-failed.jsonl'),
  cards: join(ASSETS, 'cards.jsonl')
}
const EPOCH = 'epoch'

function openDatabase(root: string) {
  const { db } = openJournalDomainDatabase(join(root, 'agent-session-domain.db'))
  buildJournalDeferredIndexes(db)
  return db
}

function schema(db: ReturnType<typeof openDatabase>): string {
  const statements = db
    .prepare(
      `SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'
       ORDER BY CASE type WHEN 'table' THEN 0 WHEN 'index' THEN 1 ELSE 2 END, name`
    )
    .all()
    .map((row) => `${String(row.sql)};`)
  // Rows a fresh database is born with.
  const seeded = db
    .prepare(`SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'`)
    .all()
    .flatMap((table) =>
      db
        .prepare(`SELECT * FROM "${String(table.name)}"`)
        .all()
        .map(
          (row) =>
            `INSERT INTO ${String(table.name)}(${Object.keys(row).join(',')}) VALUES(${Object.values(
              row
            )
              .map((value) =>
                value === null ? 'NULL' : typeof value === 'number' ? value : `'${String(value)}'`
              )
              .join(',')});`
        )
    )
  const version = Number(db.pragma('user_version', { simple: true }))
  return `${[...statements, ...seeded, `PRAGMA user_version = ${version};`].join('\n')}\n`
}

function replay(db: ReturnType<typeof openDatabase>, sessionId: string, file: string) {
  db.prepare('INSERT INTO journal_chat_state(session_id,workspace_id,epoch) VALUES(?,?,?)').run(
    sessionId,
    'workspace',
    EPOCH
  )
  let now = 1_000
  const write = (identity: never, body: never, options: object) =>
    runJournalTransaction(db, () => {
      const committed = applyJournalDomainItem(
        db,
        { sessionId, epoch: EPOCH },
        {
          kind: 'item',
          identity,
          body,
          options: { turnScope: { kind: 'thread' }, ...options, fence: 1 }
        },
        now
      )
      // The store advances the head; this replay has no store.
      db.prepare('UPDATE journal_chat_state SET last_sequence=? WHERE session_id=?').run(
        committed.cursor.sequence,
        sessionId
      )
    })
  const translator = createClaudeJournalTranslator({
    goalBackgroundWork: () => 'exited',
    coalesceMs: 0,
    sink: {
      appendItem: write as never,
      appendTombstone: () => {},
      publish: () => {}
    }
  })
  const dispatched = new Map<string, string>()
  for (const line of readFileSync(file, 'utf8').split('\n')) {
    if (!line.trim()) {
      continue
    }
    const entry = JSON.parse(line)
    now = 1_000 + Number(entry.at ?? 0)
    if (entry.kind === 'dispatch') {
      dispatched.set(entry.sentUuid, entry.clientMessageId)
      // The user's bubble is the host's submission row, not a translated frame.
      write(
        { provider: 'orca', clientMessageId: entry.clientMessageId } as never,
        { kind: 'message', role: 'user', blocks: [{ type: 'text', text: entry.text }] } as never,
        {}
      )
    } else if (entry.kind === 'prompt') {
      translator.handle({ type: 'prompt', sessionId: entry.sessionId, prompt: entry.prompt })
    } else if (entry.kind === 'prompt-cancelled') {
      translator.handle({
        type: 'prompt-cancelled',
        sessionId: entry.sessionId,
        promptKey: entry.promptKey
      })
    } else if (entry.kind === 'frame') {
      const clientMessageId = dispatched.get(entry.frame.uuid)
      const startsTurn = clientMessageId !== undefined && translator.currentTurnId === null
      translator.handle({
        type: 'message',
        sessionId,
        message: entry.frame,
        observedAt: now,
        ...(startsTurn ? { startsTurn: true as const, clientMessageId } : {})
      })
      translator.flush()
    }
  }
  translator.dispose()
  return db
    .prepare(
      `SELECT item_id,ordinal,revision,sequence,sequence_index,owner_fence,hidden,root,subagent_row,
        subagent_group_key,turn_marker,turn_item_id,kind,message_role,turn_id,opener_item_id,
        producer_agent_id,producer_parent_ref,producer_attempt,prompt,signed_out,lifecycle_state,
        live_work,unverified_end,turn_completed_at,command_entry,assistant_prose,turn_scope_kind,
        provider_turn_id,placement_json,payload_json
       FROM journal_items WHERE session_id=? ORDER BY ordinal`
    )
    .all(sessionId)
    .map((row) => ({
      ...row,
      placement_json: JSON.parse(String(row.placement_json)),
      payload_json: JSON.parse(String(row.payload_json))
    }))
}

describe.skipIf(process.platform === 'win32')('Rust chat journal assets', () => {
  it('match what this app stores', () => {
    const root = mkdtempSync(join(tmpdir(), 'orca-rust-journal-'))
    try {
      const db = openDatabase(root)
      const expected: Record<string, string> = { 'schema.sql': schema(db) }
      const rows = Object.fromEntries(
        Object.entries(SCENARIOS).map(([name, file]) => [name, replay(db, name, file)])
      )
      expected['golden-rows.json'] = `${JSON.stringify(rows, null, 2)}\n`
      db.close()
      for (const [name, content] of Object.entries(expected)) {
        if (process.env.ORCA_UPDATE_RUST_JOURNAL_ASSETS) {
          writeFileSync(join(ASSETS, name), content)
        }
        expect(readFileSync(join(ASSETS, name), 'utf8'), name).toBe(content)
      }
    } finally {
      rmSync(root, { recursive: true, force: true })
    }
  })
})
