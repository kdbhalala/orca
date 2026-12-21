# Orca SQLite storage spec (input for T06 / T07 / T08 / T09 / T10)

Every fact has a `file:line` citation, relative to the repo root, at commit `fb3703e359d`.
Schemas are in the `*.sql` files in this folder. They are generated, not hand-written:

```sh
pnpm exec tsx rust/spec/storage/dump-schemas.mts   # re-generate all .sql files
bash rust/spec/storage/inventory-json-state.sh > rust/spec/storage/json-state-files.txt
```

The script opens each store through its real TypeScript open/migrate function on a temp file
(`mkdtemp` under the OS temp dir). It never touches `~/Library/Application Support/orca`.
Generated with Node 26.15 / SQLite 3.55.0. Hot queries are in [`hot-queries.md`](./hot-queries.md).

## 1. Rules the Rust build must keep (read first)

1. **Existing DBs must open unchanged.** No `user_version` bump, no column rename, no new NOT NULL column
   without a default, until the Electron build is retired. Section 4 gives each DB's version and floor.
2. **Foreign keys are ON on every connection.** `node:sqlite` turns `foreign_keys` on by default
   (verified: `PRAGMA foreign_keys` returns 1 on a fresh `DatabaseSync`). `SyncDatabase` never turns it off
   (`src/main/sqlite/sync-database.ts:89-92`). `rusqlite` defaults to OFF: set `PRAGMA foreign_keys = ON`
   on every connection, including caches (`rows`, `bot_work`, `session-search`).
3. **`recursive_triggers` is OFF, `trusted_schema` is ON, `synchronous` default is FULL (2), `temp_store` is 0.**
   Match these where a DB does not set them itself (verified on a fresh `DatabaseSync`).
4. **SQLite >= 3.51.3 and FTS5 + JSON1.** The row-cache checkpoint worker refuses older SQLite
   because 3.51.0-3.51.2 can corrupt a WAL reset that overlaps a checkpoint
   (`src/main/sqlite/row-cache/row-cache-wal-checkpoints.ts:34-35`). `session-search` needs FTS5
   (`session-search.sql`, `messages_fts`). Bots and journal queries use `json_extract`, `json_each`, `json_remove`.
5. **Integers beyond 2^53 are an error today.** `SqliteIntegerReader` throws `RangeError` when a column
   value is not a safe JS integer (`src/main/sqlite/sqlite-integer-reader.ts:23-42`). Rust may read `i64`,
   but must not write a value TypeScript cannot read back while the Electron build can still open the file.
6. **Refuse nothing a newer build wrote; degrade instead.** See "newer file" rules per DB in section 4.
7. **Zero SQLite calls on the GPUI UI thread** (T06 hard rule). Writers run on one dedicated thread per DB.

## 2. File locations

`userData` is the Electron `userData` path. `orcad` (headless) resolves it itself.

| Host             | `userData`                                                    | Source                                                                                       |
| ---------------- | ------------------------------------------------------------- | -------------------------------------------------------------------------------------------- |
| macOS desktop    | `~/Library/Application Support/orca` (dev: `.../orca-dev`)    | `src/main/startup/configure-process.ts:229-233`, `src/main/bots/profile-state-root.ts:47-51` |
| Windows desktop  | `%APPDATA%\orca`                                              | `src/main/startup/windows-startup/windows-app-data-path.ts:46-53`                            |
| Linux desktop    | `$XDG_CONFIG_HOME/orca`, else `~/.config/orca`                | `src/main/orcad/host-runtime/orcad-app-paths.ts:26-34` (appData)                             |
| `orcad` headless | `$ORCA_USER_DATA`, else `$XDG_DATA_HOME/Orca`, else `~/.orca` | `src/main/orcad/host-runtime/orcad-app-paths.ts:17-24`                                       |
| E2E / override   | `e2eConfig.userDataDir`, `overrideUserDataPath`               | `src/main/startup/configure-process.ts:217-229`                                              |

The `orcad` data root must be on a local disk and private (`assertOrcadDataRootIsPrivate`,
`src/main/orcad/instance-lock/orcad-instance-lock.ts:25-30`; locality check `orcad-data-root-locality`).

`profileStateRoot` (`src/main/bots/profile-state-root.ts:43-62`) maps standard profile dirs
(`<appData>/orca`, `<appData>/orca-dev`, `~/.orca`, `$XDG_DATA_HOME/Orca`) to `~/.orca` for connector state.
It does **not** move any SQLite file in this spec. All DBs below sit under `userData`.

### 2.1 Database inventory

| #   | DB file                          | Location (under `userData`)                              | Schema version marker                          | Disposable?                          | Schema file                        |
| --- | -------------------------------- | -------------------------------------------------------- | ---------------------------------------------- | ------------------------------------ | ---------------------------------- |
| 1   | `profile-state.db`               | `profiles/<profileId>/profile-state.db`                  | `user_version = 3`                             | **No** (authority)                   | `profile-state.sql`                |
| 2   | `agent-session-domain.db`        | `agent-session-domain.db` (the journal `stateDirectory`) | `user_version = 2`                             | **No** (chat history)                | `agent-session-domain.sql`         |
| 3   | `agent-session-journal.db`       | same folder; legacy v1 chat journal                      | `user_version = 4`                             | No (read-only source for conversion) | `agent-session-journal-legacy.sql` |
| 4   | `orchestration.db`               | `orchestration.db`                                       | `user_version = 56`                            | **No**                               | `orchestration.sql`                |
| 5   | `bot-items.sqlite`               | `bot-items.sqlite`                                       | `user_version = 8` + `schema_meta.write_floor` | **No**                               | `bot-items.sql`                    |
| 6   | `bot-work.sqlite`                | `bot-work.sqlite`                                        | none (idempotent DDL + `ALTER` probes)         | No                                   | `bot-work.sql`                     |
| 7   | `agent-identities.db`            | `agent-hooks/[<namespace>/]agent-identities.db`          | `user_version = 1`                             | No (id mapping)                      | `agent-identities.sql`             |
| 8   | `session-search.sqlite`          | `ai-vault/session-search.sqlite`                         | `meta.schema_version = 8`                      | Yes (rebuild by rescan)              | `session-search.sql`               |
| 9   | `session-parse-cache.v10.sqlite` | `ai-vault/session-parse-cache.v10.sqlite`                | `meta.schema_version = 10`                     | Yes                                  | `session-parse-cache.sql`          |
| 10  | row caches (4 files, one layout) | see 2.2                                                  | `meta.schema_version` (per file)               | Yes (rebuild empty)                  | `keyed-json-row-cache.sql`         |

Citations: #1 `src/shared/orca-profiles/profile-state-storage-paths.ts:3-14`,
`src/main/persistence/profile-state/database/profile-state-database-schema.ts:9`.
#2/#3 `src/main/native-chat/agent-session-journal/database/journal-host-database.ts:17-25`,
`journal-domain-migrations.ts:13`, `journal-database-schema.ts:4`.
#4 `src/main/runtime/orchestration/db/orchestration-db-file.ts:4-6`, `contract-constants.ts:9`.
#5/#6 `src/main/bots/bot-items-input.ts:259-261`, `src/main/bots/bot-work-ops.ts:28-30`,
`bot-items-schema.ts:162-168`. #7 `src/main/agent-hooks/identity/agent-provider-key.ts:13-15`,
`agent-identity-worker-entry.ts:15`, `src/main/agent-hooks/server/server-runtime-env.ts:55-62`.
#8 `src/main/ai-vault-search/session-search-database-path.ts:4-6`, `session-search-schema.ts:15`,
`src/main/orcad/host-runtime/orcad-session-search.ts:19`.
#9 `src/main/ai-vault/parse-cache/session-parse-cache-version-files.ts:14-16`,
`session-parse-cache-database.ts:21`, `src/main/startup/main-process-preflight.ts:295`.

Not in this spec: `cloud/apps/relay` keeps `orca-relay.sqlite` (`cloud/apps/relay/src/database/database.ts:1569-1571`).
That is a cloud server DB, not part of the desktop/`orcad` rebuild. The PR-watch tables
(`pr_*`, from `ensurePRWatchTables`) live inside #2 and #3 (`journal-domain-database.ts:159`,
`journal-database.ts:99`); bot-group tables live inside #4.
`bot_pr_watches` lives in #5. There is **no iMessage SQLite reader in this commit**
(`grep -rn "chat.db" src native` returns nothing), so T09's iMessage item has no existing behaviour to port.

### 2.2 Row-cache files (one layout, four consumers)

| File                                | Folder                                             | `schemaVersion`              | Legacy JSON it absorbs                                                                                                                                                 |
| ----------------------------------- | -------------------------------------------------- | ---------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `mobile-notification-dismissals.db` | `userData`                                         | 1                            | `mobile-notification-dismissals.json` (`src/main/runtime/push/notifications/mobile-notification-dismissal-store.ts:25-57`)                                             |
| `last-status.db`                    | `userData/agent-hooks[/<ns>]`                      | `LAST_STATUS_SCHEMA_VERSION` | `last-status.json` (`src/main/agent-hooks/server/last-status-store.ts:10-36`)                                                                                          |
| `orca-github-cache.db`              | folder of the profile data file (`profiles/<id>/`) | 2                            | `orca-github-cache.json` (`src/main/persistence/loading-store/github-cache/github-cache-database.ts:19-39`, `user-data-path.ts:27-29`)                                 |
| `agent-model-catalog.db`            | journal `stateDirectory` (`userData`)              | 3                            | `agent-model-catalog.json` (`src/main/native-chat/agent-model-catalog/agent-model-catalog-persistence.ts:17,39-42`, `.../structured-agent-model-catalog-wiring.ts:36`) |

## 3. Common open behaviour (`SyncDatabase`)

- Wrapper over `node:sqlite` `DatabaseSync`; options are only `readOnly` and `timeout`
  (`src/main/sqlite/sync-database.ts:89-92`). No extensions, default page size 4096.
- Statement cache: 256 entries, LRU; statements with `*` or `PRAGMA` are not cached
  (`sync-database.ts:22-31`). DDL clears the cache (`sync-database.ts:133-146`). Rust: use `prepare_cached` with capacity 256.
- File hardening, `chmod 0o600` on the DB, `-wal`, `-shm` (POSIX only; Windows relies on the `userData` DACL;
  `chmod` errors are ignored on network file systems): `src/main/sqlite/harden-database-files.ts:4-17`.
  Called after open by profile-state (`profile-state-database.ts:105`), journal (`journal-database.ts:80`,
  `journal-domain-database.ts:160`), orchestration (`database-file-permissions.ts:3-5`), bots
  (`bot-work-store.ts:90`, `bot-items-store.ts:53-55`), parse cache (`session-parse-cache-database.ts:324`),
  identities (`agent-identity-worker-entry.ts:147`), row caches (`keyed-json-row-cache.ts:254`).
  Search index: harden not called (`grep hardenSqlite` shows no call in `src/main/ai-vault-search`); it inherits
  the umask-created mode. Rust should harden it too (stricter, safe).
- Directories created for caches use mode `0o700` (`keyed-json-row-cache.ts:248`, `session-parse-cache-database.ts:90`).
- `close()` under Bun runs `wal_checkpoint(TRUNCATE)` with `busy_timeout = 0` (`sync-database.ts:187-196`).
  Node and Electron do not checkpoint on close beyond SQLite's own last-connection checkpoint.
- Read-only opens of a WAL DB whose `-shm` is missing need a brief writable bootstrap under Bun
  (`sync-database.ts:92-113`). `rusqlite` read-only opens on WAL DBs have the same limit: open writable
  (or `immutable=1` on a snapshot copy) when only reading a foreign DB.
- Corruption classification (`SQLITE_CORRUPT`, `SQLITE_NOTADB`, `file is not a database`,
  `database disk image is malformed`): `versioned-cache-database.ts:78-90`.

### 3.1 Versioned cache open (`openVersionedCacheDatabase`; #8, #9, #10)

`src/main/sqlite/versioned-cache-database.ts`:

1. `mkdir -p` the folder (`:35-38`).
2. Open, then `PRAGMA busy_timeout = <ms, default 5000>`, optional `page_size`, `auto_vacuum = INCREMENTAL`,
   `journal_mode = WAL` (`:92-119`), then `synchronous = NORMAL; journal_size_limit = 8388608;`
   and optional `wal_autocheckpoint` (`:113`). `auto_vacuum` is set before any table exists.
3. If a `meta` table exists and `meta.schema_version != expected` (or is unparseable), **delete the file and
   `-wal -shm -journal`, then recreate** (`:52-75`, `:138-147`). No in-place migration for caches.
4. Run idempotent DDL, `afterSchema`, then `INSERT OR REPLACE INTO meta('schema_version', N)` (`:64-69`).
5. On a corruption error: delete once and retry once (`:39-49`).

**Rust rule:** a cache file with a different `schema_version` is deleted and rebuilt, exactly as above.
A Rust build must never reuse a cache file of another version, and must not delete a file whose
`schema_version` equals its own. Parse caches already keep **one file per version** (`session-parse-cache.v10.sqlite`)
and prune all but one other version (`session-parse-cache-version-files.ts:7-12,22-50`).

## 4. Per-database spec

### 4.1 `profile-state.db` (authority for T07)

- **Open sequence** (`src/main/persistence/profile-state/database/profile-state-database.ts:46-122`):
  probe open (`fileMustExist` when the authority marker exists); `PRAGMA user_version`; `PRAGMA quick_check`
  must return `ok`; version > 3 opens **read-only** and the writer refuses
  (`ProfileStateDatabaseOpenError('newer-schema')`, `:35-41,69-89`); version 1..3 validates schema
  (`verifyProfileStateSchema`) _before_ any pragma; version 0 requires an empty schema.
- **PRAGMAs** (`:199-213`): `journal_mode = WAL` (must report `wal`), `busy_timeout = 5000`,
  `foreign_keys = ON`, `synchronous = FULL`, `checkpoint_fullfsync = ON`, `journal_size_limit = 8388608`.
  New file: `auto_vacuum = INCREMENTAL` before tables (`:224-227`). Page size 4096 (dump).
  **No** `cache_size`, so SQLite default (-2000 = 2 MiB). Matches T06's `cache_size = -2000`.
- **Schema/version**: `user_version = 3` (`profile-state-database-schema.ts:9`). `createProfileStateTablesSql()`
  builds `profile_state_meta`, `profile_state_documents`, `profile_state_automation_runs_meta`,
  `profile_state_automation_runs` (`:15-39`). Additive objects added on **every writable open with no version bump**
  so v3 builds ignore them: `profile_state_document_parts`, `profile_state_document_parts_meta`,
  `idx_profile_state_document_parts_domain_ordinal`, `idx_profile_state_automation_runs_ordinal` (`:50-72`,
  called at `profile-state-database.ts:104`). **No write-floor table.** Older builds must only see v3.
  Migration history: v0 -> v3 in one transaction (`migrateProfileStateSchema`, `:215-239`);
  `migrateAutomationRunsStorage(db, storedVersion)` moves the automation-run history out of the
  `automationRuns` document into `profile_state_automation_runs` (`profile-state-automation-runs-migration.ts`).
  A v1/v2 file must still open: Rust must port that function, not assume v3.
- **Authority marker**: `profile-state.db.authority` (text `sqlite\n`), written durably before the first SQLite write
  (`profile-state-authority-marker.ts:5-35`). If the marker exists the DB **must** exist; a missing DB must not
  silently re-import stale JSON. Marker is removed only by explicit JSON recovery
  (`src/main/persistence/profile-state/legacy-json/README.md`, "durable ... marker").
- **Writers/readers**: single writer **worker thread** `orca-profile-state-writer`
  (`writer/profile-state-writer-worker-entry.ts:2,20,235`); reads and offline readers use short-lived read-only handles
  (`openProfileStateDatabaseReadOnly`, `profile-state-database.ts:129-186`, `busy_timeout 5000`).
  Writer idle policy: after 30 s idle `incremental_vacuum(256)` when >= 64 free pages, then `shrink_memory`
  (`profile-state-writer-worker-entry.ts:26-31,57-80`); after 5 min idle forgets cached domains (`:96`);
  on close, a legacy non-incremental file with >= 1024 free pages and <= 64 MiB live data is `VACUUM`ed
  into `auto_vacuum = INCREMENTAL` (`:104-120`).
- **WAL checkpoint**: SQLite default `wal_autocheckpoint` (1000 pages); `journal_size_limit` 8 MiB truncates the WAL
  after checkpoint; no custom worker.
- **Locking** (cross-process): a directory-based protocol under `<userData>/.profile-state-access/{participants,candidates,maintenance}`;
  owner records are JSON `{token,pid,host,platform,pidNamespace}`
  (`src/main/persistence/profile-state/access/profile-state-access-owner.ts:37-42,54-57,79-103`).
  Runtime admission (`acquireProfileStateRuntimeAdmission`, `profile-state-access.ts:64-76`) and exclusive
  maintenance (`acquireProfileStateMaintenance`, `:79`) exclude readers/writers during recovery. T07 step "offline-access
  read-only mode" depends on this protocol: port it byte-for-byte or share it with the Electron build.
- **Backups**: immutable `profile-state.db.backup.<epochMs>-<uuidv4>.db`, keep 5, at most one per hour, retry after 1 min
  (`backup/profile-state-backup-path.ts:7-28`, `backup-rotation.ts:11-13,75-92`), made by a worker with `db.backup`
  (`profile-state-backup-worker-entry.ts`). Pre-migration backup: `profile-state-pre-migration-backup.ts`.
- **Legacy JSON** (T10 input): `orca-data.json` + five `.bak.<0..4>` rotating copies
  (`profile-state-legacy-backup-path.ts:3-7`), plus `userData/orca-data.json` for pre-profile layouts
  (`profile-storage-paths.ts:9`, `orcad-state-snapshot-members.ts:2-9`). Import never edits the original JSON;
  retained exports keep the latest 5 (`legacy-json/README.md`). Floor: updater refuses builds below v1.4.214
  (first stable SQLite release), so **every supported user already has either SQLite or legacy JSON**.

### 4.2 `agent-session-domain.db` (chat journal; T08)

- **Open** (`src/main/native-chat/agent-session-journal/database/journal-domain-database.ts:131-168`):
  `user_version > 2` opens read-only (writer must refuse) (`:142-146`); if 0, `auto_vacuum = INCREMENTAL` first;
  then `busy_timeout = 5000`, `foreign_keys = ON`, `journal_mode = WAL`, `synchronous = NORMAL`,
  `checkpoint_fullfsync = ON`, `journal_size_limit = 134217728` (128 MiB)
  (`journal-database.ts:19-21`, `journal-domain-database.ts:150-155`). Then `migrateJournalDomainSchema`,
  `tryFoldJournalTextTails` (folds saved text tails before any chat opens), `ensurePRWatchTables`, harden.
- **Migration history** (`journal-domain-migrations.ts:13-50`): v0 -> executes `JOURNAL_DOMAIN_SCHEMA_001`;
  v1 -> `ALTER TABLE journal_items ADD COLUMN wire_version INTEGER`; target `user_version = 2`.
  Additive, **no version bump** (older released builds ignore them): `ensureJournalAdditiveColumns`
  (`journal_items.output_blob`, `.wire_blob`, `.item_owner_json`, `journal_queue_cards.item_owner_json`, `:40-56`),
  `ensureJournalQueueHoldColumns`, `ensureJournalTextTailTable`, `ensureJournalLookupIndexes`,
  `ensureJournalPromptEligibility`, `ensureJournalConnectorRepliesSchema`, `ensureRewindCheckpointsTable`,
  `ensureAgentSessionBackgroundTable`, `ensureJournalRetirePending`. Rust must run the same `IF NOT EXISTS` set so
  that a fresh Rust-created file equals `agent-session-domain.sql`.
- **First creation from legacy**: if `agent-session-domain.db` does not exist, build it in
  `<stateDirectory>/.journal-domain-import-<pid>-<rand>/snapshot.db`, import the legacy journal
  (`importJournalDomainProfile`), write `agent_session_store_meta` keys `JOURNAL_LEGACY_SOURCE_RECEIPT`,
  `JOURNAL_LEGACY_REVISIONS_KEPT = '1'`, `journal.legacy-converted-by.v1 = <ORCA_APP_VERSION|'unknown'>`, run
  `wal_checkpoint(TRUNCATE)` (must fold fully), then publish with `link(2)` (EEXIST means another initializer won)
  (`journal-domain-database.ts:30-92`, `journal-host-database.ts:28`). Dead-PID initializer dirs are deleted
  (`:110-129`). **Rust must keep this protocol** or an old/new build race corrupts chats. If it exists,
  `absorbOlderOrcaWrites` reconciles chats an older Orca wrote to the legacy file (`:95-108`).
- **Writers/readers**: one **writer worker thread** (`journal-sql-owner-worker.ts`, `journal-sql-worker-entry.ts`,
  writer `cache_size = -16384`, `journal-sql-worker-writes.ts:71`); a **reader pool** of worker threads, each
  `readonly`, `cache_size = -2048`, `timeout 5000` (`journal-sql-reader-entry.ts:103-104`, pool
  `journal-sql-reader-pool.ts`); a dedicated **checkpoint worker** (`journal-checkpoint-owner.ts`,
  `journal-checkpoint-worker-source.ts:18-19`). Main-process `JournalHostDatabase` holds one connection per profile
  with a 30 s idle shrink (`journal-host-database.ts:41-63`, `sqlite-idle-shrink-timer.ts:3`).
- **WAL checkpoint policy**: the writer connection's `wal_autocheckpoint` is **1000 frames when it checkpoints alone**
  and **10000 frames as a backstop while the worker owns checkpoints** (`journal-checkpoint-owner.ts:12-13,120-135`);
  the worker runs `PASSIVE` when >= 1000 frames behind (`journal-checkpoint-worker-thread.ts:7,79`); writer relief
  runs `PASSIVE` then `TRUNCATE` (`journal-wal-writer-relief.ts:24-29`). `journal_size_limit` 128 MiB.
- **Locking**: the single-writer rule comes from the orcad/desktop instance locks (Electron
  `requestSingleInstanceLock`, `src/main/startup/profile-startup/single-instance-lock.ts:25`; `orcad.lock`,
  `src/main/orcad/instance-lock/orcad-instance-lock.ts:53`), not from SQLite. The legacy-file retirement uses
  `native/journal-file-lock` (4.3).
- **Newer-file rule**: `user_version > 2` -> read-only; writer must stop and report
  `journalOpenRefusalError` (`replay/journal-open-failure`). No write-floor table exists for this DB.

### 4.3 `agent-session-journal.db` (legacy v1 chat journal)

- Open: `openJournalDatabase` (`journal-database.ts:54-89`): `user_version > 4` read-only; `0 < version < 3`
  throws `JournalUnreleasedSchemaError` (never auto-migrate unreleased dev schemas;
  `journal-database-schema.ts:7`, `journal-database.ts:69-76`); PRAGMAs as 4.2 (`:105-116`); target
  `user_version = 4` (`journal-database-schema.ts:4`); additive tables on every open (`:91-100`).
- Role in the Rust build: **read-only conversion source** for `agent-session-domain.db` and the file older
  Orca builds keep writing after a downgrade. Rust never writes it, except retirement below.
- **Retirement** (delete after conversion): `journal-legacy-retirement*.ts`. It must hold the exact SQLite main-file lock
  while deleting `-wal`, `-shm` and the main file. `native/journal-file-lock/main.c` takes an
  `fcntl(F_SETLK, F_WRLCK)` on bytes `0x40000000..+512` (SQLite's pending/reserved/shared range; `main.c:193-208`
  region), reads `retire <wal bytes>` on stdin and removes only a WAL of exactly that size; Windows uses the same
  range via `LockFileEx` (`main.c`, `_WIN32` branch). Exit codes 0 done, 2 usage, 3 open/stat, 4 unsupported,
  5 close, 6 lock held, 7 companions not removable, 8 removal failed (`main.c:1-14`). Spawn path:
  `journal-legacy-file-lock.ts:23-40`. T06 may port the byte-range locks with `fs2`/`LockFileEx`
  **only if it keeps the same byte range**, because an Electron build may still hold the same file.

### 4.4 `orchestration.db` (T08/T07 neighbour; mailbox, runs, dispatches, bot groups)

- **Open** (`src/main/runtime/orchestration/db/orchestration-db.ts:88-104`), in this order:
  `busy_timeout = 5000; auto_vacuum = INCREMENTAL; journal_mode = WAL; synchronous = NORMAL;
  journal_size_limit = 8388608; temp_store = MEMORY; cache_size = -32768` (32 MiB). No `mmap_size`
  (Windows `ERROR_USER_MAPPED_FILE` and POSIX truncate SIGBUS; comment `:93-95`). `foreign_keys` default (ON).
  Then `createTables`, `migrate`, `migratePairedServerAccessFromAllowances`, `installWorkerDockSchema`, column probes
  (`ALTER TABLE ... ADD COLUMN` for `messages.answer_sender_snapshot/reply_to/whole_offer_operation_id`,
  `federation_relay_items.answer_sender_report`, `message_dispatch_provenance.sender_snapshot`, `:128-153`),
  `CREATE INDEX IF NOT EXISTS` set (`:155-260`), triggers, `installRemovedWorkCapture`,
  `backfillStructuredWorkerOrcaSessionIds`, `backfillFederatedStubHomeRuns`.
- **Version**: `SCHEMA_VERSION = 56` (`contract-constants.ts:9`); migrations v2..v56 run in one
  `BEGIN IMMEDIATE ... COMMIT` and bump `user_version` last (`schema/migrate.ts:35-82`). If the stored version is
  **greater** than 56, `resolveOrchestrationMigrationStartVersion` returns the stored version and `migrate` is a
  no-op (`orchestration-schema-version-skew.ts:210-216`); the open path still runs additive DDL. There is **no write
  floor** and **no read-only fallback** for newer files: a Rust build **must not** assume the newest schema, and
  must not drop columns/indexes it does not know.
  "Pre-Run" files that claim post-v6 versions are re-run from the first missing post-v6 step by column probes
  (`postV6ResumeStep`, `orchestration-schema-version-skew.ts:1-208`, tables `POST_V6_COLUMNS` and
  `VERSIONED_POST_V6_COLUMNS`). Port those probes; they decide the start version.
- **Migration history the Rust side must accept** (file in `src/main/runtime/orchestration/db/schema/`):

| Step    | File                                                                                                                 | What changed                                                                                                              |
| ------- | -------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------- |
| v2-v12  | `migrate-v2-v12.ts`                                                                                                  | Early tables (tasks, messages, gates, coordinator runs)                                                                   |
| v13-v30 | `migrate-v13-v30.ts`                                                                                                 | Run model, `run_id` columns, contract/capability columns, federation sequences                                            |
| v31-v34 | `migrate-legacy-contract-storage.ts`, `migrate-mailbox-pointer-enter-v33.ts`, `migrate-role-mailbox-delivery-v34.ts` | Creator/host/depth/retry identity; `endpoint_id`; recovery counters; `pointer_enter_pending`; `deliveries.mailbox_handle` |
| v35     | `migrate-v35.ts`                                                                                                     | Remove unread v31 identity columns; repair stored schema; drop obsolete lifecycle triggers                                |
| v36     | `migrate-v36.ts`                                                                                                     | `consumer_generation` on local/federated attachments                                                                      |
| v37     | `migrate-v37.ts`                                                                                                     | `creator_handle`, `creator_pane_key`                                                                                      |
| v38     | `migrate-v38.ts`                                                                                                     | Close unanswerable questions on settled Dispatches                                                                        |
| v39     | `migrate-v39.ts`                                                                                                     | Rebuild archive CHECK for structured journals                                                                             |
| v40     | `migrate-v40.ts`                                                                                                     | `home_run_id`; stub home Runs for v1.4.198 attachments                                                                    |
| v41     | `migrate-v41.ts`                                                                                                     | Drop delivery uniqueness (batches); derived delivery view/trigger rebuilt                                                 |
| v42     | `migrate-v42.ts`                                                                                                     | Orca session id columns (`coordinator_orca_session_id[_generation]`, `assignee_/creator_orca_session_id`)                 |
| v43     | `migrate-v43.ts`                                                                                                     | Rewrite address columns (frozen literals; bodies untouched)                                                               |
| v44     | `migrate-v44.ts`                                                                                                     | `auto_release_at`, `auto_release_dispatch_id`                                                                             |
| v45     | `migrate-v45.ts`                                                                                                     | `home_auto_release_at/state` on `federated_dispatches`                                                                    |
| v46     | `migrate-v46.ts`                                                                                                     | Follow-up dispatch links (`follow_up_of_dispatch_id`, `follow_up_mail_at`), `resume_session`                              |
| v47     | `migrate-v47.ts`                                                                                                     | `creator_turn_source`                                                                                                     |
| v48     | `migrate-v48.ts`                                                                                                     | `origin_ref`, bot items dispatch origin, creator index, bot mail keyed by send                                            |
| v49     | `migrate-v49.ts`                                                                                                     | Point-lookup indexes for legacy Run coordinators                                                                          |
| v50     | `migrate-v50.ts`                                                                                                     | Question-taker, notice flag, unanswered outcome columns; `for_message_id`                                                 |
| v51     | `migrate-v51.ts`                                                                                                     | Worker-as-chat flag                                                                                                       |
| v52     | `migrate-v52.ts`                                                                                                     | Passive progress note on active worker Dispatch                                                                           |
| v53     | `migrate-v53.ts`                                                                                                     | `brief_fetched_at` + brief context                                                                                        |
| v54     | `migrate-v54.ts`                                                                                                     | Acts-for stamp on Dispatch                                                                                                |
| v55     | `migrate-v55.ts`                                                                                                     | Who started a Dispatch / coordinator Run                                                                                  |
| v56     | `migrate-v56.ts`                                                                                                     | Boot id for worker terminal process                                                                                       |

Fork upgrade is covered by `schema/v52-fork-upgrade.test.ts`; derived-delivery by
`derived-delivery-migration.test.ts`. A Rust importer can skip v2..v55 only if it refuses files below the
oldest supported version. Recommended: support **v50..v56 in place** and refuse older with the message
"open and close once in Orca <x> to upgrade", because v2..v49 involve table rebuilds with legacy shapes.
(Decision for the coordinator; see section 8.)

- **Connection-local objects** (not in the file; Rust must re-create per connection): `TEMP TRIGGER`s
  `orca_dispatch_*_notice`, `orca_worker_*_notice`, `orca_worker_resource_*_notice`
  (`worker-status-notice.ts:20-60`), `orchestration_presentation_*` and temp tables
  (`dispatch-context/presentation-completion-schema.ts:17-30`), `orchestration_cache_own_r*`
  (`cache-revisions/orchestration-cache-revision-schema.ts:243`), projection debt/dirty tables
  (`crew/orchestration-projection-debt.ts:8`, `orchestration-projection-invalidations.ts:64-65`),
  `agent_sender_generation` (`runtime/agent-senders/runtime-agent-sender-history-triggers.ts:62-67`).
  They call **application SQL functions** registered per connection: `orca_worker_status_changed`,
  `orca_armed_auto_release_changed` (`worker-status-notice.ts:4-5`), `orca_agent_sender_generation_changed`
  (`runtime-agent-sender-history-triggers.ts:11`), `orchestration_completion_epoch`,
  `orchestration_presentation_now` (`presentation-completion-source.ts:20-21`),
  `invalidate_bot_needs_you` (`bot-item-needs-you-counts.ts:139`). Verified: none of these names appears in the
  persisted `*.sql` dumps, so a connection that does not register them cannot break the file. A Rust writer
  that skips the TEMP triggers misses crew/dock notifications but corrupts nothing.
- **Writers/readers**: main/runtime thread holds the writer (`runtime-orchestration-database-access.ts:64-85`);
  a **read-only reader worker** (`reader-worker/orchestration-reader-entry.ts:29-40`: `readonly`, `timeout 5000`,
  `cache_size = -16384`); **checkpoint worker thread** (`maintenance/orchestration-checkpoint-thread.ts`):
  PASSIVE when WAL >= `32 + 1000*(4096+24)` bytes, poll 5 s idle / 250 ms busy / 100 ms catch-up, retire after 10 s idle,
  `TRUNCATE` when idle (`orchestration-checkpoint-worker-source.ts:18-36`, thread consts `:7-21`). Receipt writes nudge
  the worker every 64 writes (`runtime-orchestration-database-access.ts:76-80`). Idle `shrink_memory` after 5 min
  (`orchestration-db.ts:44`). Incremental conversion worker: `maintenance/orchestration-db-incremental-conversion.ts:88`
  (`busy_timeout = 0; temp_store = MEMORY`).
- **WSL project moves rewrite this DB**: `wsl-move-orchestration-history-rewrite.ts:202` opens it with
  `fileMustExist`, `timeout` `BUSY_TIMEOUT_MS`. T10's WSL move task must keep a writer for it.

### 4.5 `bot-items.sqlite` and `bot-work.sqlite` (bots)

- **bot-items**: `BotItemsStore.open` (`src/main/bots/bot-items-store.ts:36-52`): `journal_mode = WAL`,
  `busy_timeout = 5000`, then `migrateBotItems`. `synchronous` stays at node default FULL. Uses the shared
  **write-floor** helper (`src/main/sqlite/sqlite-schema-write-floor.ts`): forward-only `user_version` steps, each in
  `BEGIN IMMEDIATE`, writing `schema_meta('write_floor')` first (`:53-84`).
  `BOT_ITEMS_MIGRATIONS` has **8 steps** (`bot-items-schema.ts:162-168`); steps 1-5 `raisesWriteFloor = true`
  (items table, needs-you index, `snoozed_until`, `items_next` rebuild, `assignee_kind`/`reassign_event`);
  steps 6-8 `false` (`bot_pr_watches`, sharing preview catch-up, needs-you accounts index). **Floor after step 8 = 5**.
  Access rule (`sqliteSchemaAccess`, `:23-30`): `version <= known` -> `current`; newer with stored floor <= known
  -> `newer` (may write rows, must not change schema); else `read-only`. Rust must implement exactly this
  triple. On `current`, additive DDL runs on every open (`ensureItemsAccountsColumn`, `BOT_ITEMS_INDEX_SQL`,
  `ensureActiveItemLinksTable`, `bot-items-schema.ts:267-274`; extra indexes `bot-items-store.ts:40-47`). On
  `newer` / `read-only` none of that DDL runs.
- **bot-work**: no version; `journal_mode = WAL`, `busy_timeout = 5000`, probes `pragma_table_info('bot_work')`
  and `ALTER TABLE bot_work ADD COLUMN` for each of `ADDED_COLUMNS`, then `BOT_WORK_SCHEMA` (`bot-work-store.ts:72-93`).
- **Process**: both run inside the bots DB worker thread (`src/main/bots/db-worker/bots-db-worker-entry.ts:37,47`).
  Checkpoint: SQLite default; both files are small.

### 4.6 `agent-identities.db`

- `openIdentityDatabase` (`agent-identity-worker-entry.ts:255-296`): `busy_timeout` (default 25 ms,
  `:149`), reads `user_version`; `> 1` -> read-only (identities resolve, none minted); else
  `journal_mode = WAL`, `synchronous = NORMAL`, `foreign_keys = ON`, and if `< 1` runs `SCHEMA_SQL` +
  `user_version = 1` in `BEGIN IMMEDIATE`. Reverse-lookup indexes are created on writable opens only
  (`:156-163`, `LOOKUP_INDEX_SQL` `:34-37`). Worker thread: `agent-identity-worker-entry.ts:316`.
  Location tracks `last-status.json` (`agent-provider-key.ts:13-15`, `server-agent-identities.ts:54`).

### 4.7 `session-search.sqlite` (AI vault search; disposable)

- `openSessionSearchDatabase` (`ai-vault-search/storage/session-search-schema.ts:150-179`) uses the versioned-cache open
  (section 3.1), default page size, `schema_version = 8`. After schema: `INSERT OR IGNORE` of
  `index_incarnation` (uuid) and `index_maintenance_generation`, FTS5 `automerge = 8` (`:164`), one repair `UPDATE`
  for old Cursor rows, then `ALTER TABLE files ADD COLUMN prefix_hash` under `BEGIN IMMEDIATE` (`:181-193`).
  FTS5 tokenizer: `unicode61 tokenchars '_.-/+'` (`:18`).
- Writer is the **search worker thread** (`ai-vault-search/worker/session-search-worker-entry.ts:106-123`), or the
  in-process store when disabled (`session-search-in-process-service.ts:26`, `session-search-direct-store.ts:90`).
  A spill DB (`new SyncDatabase('')`, `temp_store = FILE`, `cache_size = -64`, `mmap_size = 0`) buffers bulk writes
  (`session-search-write-buffer.ts:72-75`). Readers open `readonly` (`session-search-worker-entry.ts:106`).
- Safe to rebuild: if the Rust build changes the tokenizer or schema it must bump `schema_version` and **use a new
  file name**, so Electron and Rust can coexist (as the parse cache does).

### 4.8 `session-parse-cache.v10.sqlite` (AI vault parse cache; disposable)

- `SessionParseCacheDatabase` (`session-parse-cache-database.ts:94-126,316-326`): versioned-cache open,
  `page_size = 8192`, dir mode `0o700`, `schema_version = 10`, `afterSchema = ensureSideTables`
  (`scope_cwds`, `resume_points`). `ROWS_REPAIR_ENTRIES` (`:33-70`) delete rows per `*_rows_version` meta key
  once, to force a re-parse of affected agents. Runs in the **forked scanner service child process**
  (`ai-vault/scan-service/session-scanner-service-spawn.ts:96`). 30 s idle shrink (`:97`). A legacy
  `ai-vault/session-parse-cache.json` is imported once (`session-parse-cache-legacy-json`, preflight
  `main-process-preflight.ts:295`).

### 4.9 Row caches (`rows`, `meta`)

- `KeyedJsonRowCache` (`src/main/sqlite/row-cache/keyed-json-row-cache.ts:21-31`): tables
  `meta(key,value)` and `rows(key, seq, value)`; versioned-cache open (3.1) with directory mode `0o700`,
  default busy timeout **25 ms** (`:21`), per-caller override (github cache `GITHUB_CACHE_ROUTINE_BUSY_TIMEOUT_MS`;
  last-status 0). Writes touch only changed rows (`INSERT ... ON CONFLICT(key) DO UPDATE`, `DELETE`), inside one
  transaction that also records `legacy_import_receipt` (`:140-200`). `PRAGMA data_version` detects other writers
  and decides baseline reuse (`:147-190`).
- **WAL**: `wal_autocheckpoint = 0` when the off-main checkpoint worker is available
  (`:250`); worker issues `PASSIVE` only when >= 1000 frames pending (`row-cache-wal-checkpoints.ts:13,50-55`),
  `IDLE_TEARDOWN_MS = 60_000`, response deadline 30 s, hands back after 3 failures (`:6-15`). Idle shrink 30 s.
- **Legacy JSON import rule**: the JSON file is newer than the rows unless the rows record importing exactly its bytes
  (`legacy_import_receipt`); an imported or rejected file is deleted after commit (`:52-97`, `legacy-json-source.ts`).
  This is a dual-write bridge that T10 wants removed: Rust may drop the bridge only after the same release
  deletes the JSON files.

## 5. Foreign SQLite DBs (read-only; T09)

Orca never writes these. All are opened `readonly` via `SyncDatabase` unless noted. Copy-then-read is used when the
source is live or locked.

| DB                                                        | Path pattern                                                                                                                                                    | How Orca reads                                                                                    | Cite                                                                                                                                                                                                                                                                                                     |
| --------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| OpenCode sessions                                         | `<opencode data>/opencode.db` (`state.db`/`sessions.db`/`db.sqlite` names for hermes/devin/zcode)                                                               | `readonly`, `query_only = ON`, `busy_timeout 1500` (0 on WSL UNC); `<db>#<sessionId>` pseudo-path | `ai-vault/scanners/opencode/sqlite/session-scanner-opencode-sqlite-open.ts:15-35`, `src/shared/agent-session/lifecycle/provider-handles/opencode-sqlite-session-path.ts:1-10`                                                                                                                            |
| OpenCode usage                                            | same file                                                                                                                                                       | `readonly`, `fileMustExist`                                                                       | `src/main/opencode-usage/scanner.ts:75`                                                                                                                                                                                                                                                                  |
| OpenCode credential / binder / prompt failure             | same file                                                                                                                                                       | foreign reader worker `orca-foreign-sqlite-reader`                                                | `src/main/foreign-sqlite-readers/readers/opencode-*.ts`, `foreign-sqlite-reader-spawn.ts:23-28`                                                                                                                                                                                                          |
| OpenCode account capture                                  | `<home>/opencode/opencode.db` -> private copy                                                                                                                   | `readonly` + `db.backup()` then validates snapshot                                                | `src/main/managed-data-accounts/credential-capture.ts:109-135`                                                                                                                                                                                                                                           |
| Codex state                                               | `<codexHome>/state_<n>.sqlite` (highest `n`)                                                                                                                    | `readonly`, `fileMustExist`, `timeout 250`                                                        | `src/main/codex/history/index/codex-state-db.ts:10,26-43,88,192`, `foreign-sqlite-readers/readers/codex-state-thread-info.ts:34`                                                                                                                                                                         |
| Codex goals                                               | `<codexHome>/goals_1.sqlite`                                                                                                                                    | same                                                                                              | `readers/codex-thread-goal-status.ts:7,15-22`                                                                                                                                                                                                                                                            |
| Hermes / Devin / ZCode / OpenCode2 / Antigravity / Cursor | `state.db`, `sessions.db`, `~/.zcode/cli/db/db.sqlite`, `conversation_summaries.db`, `store.db`, `<Cursor config>/User/globalStorage/state.vscdb` (`ItemTable`) | `readonly`, `fileMustExist`                                                                       | `ai-vault/scanners/hermes/session-scanner-hermes-sources.ts:76`, `devin/session-scanner-devin-sources.ts:29`, `zcode/session-scanner-zcode-sources.ts:15`, `cursor/session-scanner-cursor-acp-sessions.ts:98`, `readers/cursor-profile.ts:30-44`, `rate-limits/providers/cursor/cursor-auth-paths.ts:22` |
| Orca journal as AI-vault source                           | `agent-session-domain.db`                                                                                                                                       | scanner reads Orca's own journal read-only                                                        | `ai-vault/scanners/orca-journal/session-scanner-orca-journal-sqlite-read.ts`                                                                                                                                                                                                                             |
| Browser history                                           | Chromium `History`, Firefox `places.sqlite`, Safari `~/Library/Safari/History.db`                                                                               | **snapshot copy** (CoW clone `COPYFILE_FICLONE`, plus `-wal`) to a temp dir, then `readonly`      | `readers/browser-history-snapshot.ts:61-71,110-135`, `browser/import/browser-history-import.ts:21-25`, `readers/browser-history.ts:156-180`                                                                                                                                                              |
| Chromium cookies                                          | `<profile>/Cookies` (+ WAL; file name `options.fileName ?? 'Cookies'`)                                                                                          | consistent snapshot of DB + WAL before decrypt                                                    | `browser/cookies/chromium/prepare-import.ts:30-33`, `chromium-cookie-snapshot.ts:123`                                                                                                                                                                                                                    |
| Firefox cookies                                           | `<profile>/cookies.sqlite`                                                                                                                                      | read                                                                                              | `browser/cookies/sources/browser-cookie-source-profiles.ts:284-294`                                                                                                                                                                                                                                      |
| Chromium passwords                                        | `Login Data`, `Login Data For Account`                                                                                                                          | copy then read                                                                                    | `src/main/browser-passwords/browser-password-chromium-import.ts:20,114`                                                                                                                                                                                                                                  |
| macOS TCC                                                 | `~/Library/Application Support/com.apple.TCC/TCC.db`                                                                                                            | existence/readability probe for Full Disk Access                                                  | `src/main/macos-permissions/macos-full-disk-access-status.ts:34-35`                                                                                                                                                                                                                                      |

Rules for the Rust reader (T09): open with `SQLITE_OPEN_READ_ONLY`; for WAL DBs another process holds, copy
`db`, `-wal`, `-shm` to a private temp dir (mode `0700`) and read the copy; cap bytes; never follow symlinks;
delete the snapshot dir after the read. Map `SQLITE_BUSY`/`LOCKED` to "retry later", not "corrupt"
(`sqlite-read-failure.ts`: `isTransientSqliteContention`). Foreign tables are not versioned by Orca: every query
must tolerate a missing table/column (see `codex-state-thread-info.ts:36`, which probes `sqlite_master`).

## 6. JSON state files still written (T10 input)

`json-state-files.txt` lists all 309 `*.json` filename literals in `src/main` + `src/shared` (heuristic; it
includes foreign agent configs Orca only edits). The Orca-owned **state** that matters to the storage rebuild:

| File                                                                                                                                                             | Where                                  | Role                                                                                                                       | Cite                                                                                                                                                                                                                                 |
| ---------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------- | -------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `orca-profile-index.json`                                                                                                                                        | `userData`                             | Profile list + active profile; **stays JSON**                                                                              | `src/main/orca-profiles/profile-storage-paths.ts:11,31-33`                                                                                                                                                                           |
| `orca-data.json` + `.bak.0..4`                                                                                                                                   | `userData` (legacy) / `profiles/<id>/` | Legacy profile state; import-only, never rewritten after SQLite authority                                                  | `profile-state-legacy-backup-path.ts:3-7`, `legacy-json/README.md`                                                                                                                                                                   |
| `profile-move-intents/`                                                                                                                                          | `userData`                             | Cross-profile move recovery journals                                                                                       | `profile-storage-paths.ts:15`, `orcad-state-snapshot-members.ts:8`                                                                                                                                                                   |
| `orca-devices.json`, `orca-e2ee-keypair.json`                                                                                                                    | `userData`                             | **Mobile device registry + E2EE keys**. Written by the RPC pairing code; must stay byte-compatible so mobile keeps working | `src/main/runtime/rpc/server/pairing/mobile-pairing-files.ts:3-13`, `src/shared/remote-runtime/host-store/runtime-e2ee-keypair-file.ts:5`                                                                                            |
| `bot-share-devices.json`, `bot-share-picks.json`                                                                                                                 | `userData`                             | Bot sharing device list / picks                                                                                            | `mobile-pairing-files.ts:5`, `src/main/runtime/orca-runtime-bot-shares.ts:34`                                                                                                                                                        |
| `remote-runtime-e2ee-v2-hosts.json`                                                                                                                              | `userData`                             | E2EE v2 host latch                                                                                                         | `src/shared/remote-runtime/e2ee/node/remote-runtime-e2ee-v2-host-latch.ts:12`                                                                                                                                                        |
| `agent-hooks/last-status.json`                                                                                                                                   | `userData/agent-hooks[/<ns>]`          | Absorbed into `last-status.db`; JSON kept as import source                                                                 | `server-runtime-env.ts:55-62`                                                                                                                                                                                                        |
| `orca-github-cache.json`, `agent-model-catalog.json`, `mobile-notification-dismissals.json`, `ai-vault/session-parse-cache.json`                                 | various                                | Absorbed into row caches / parse cache, JSON deleted after import                                                          | section 2.2, 4.8                                                                                                                                                                                                                     |
| `agent-session-recovery.json`, `agent-session-recovery-automatic.json`                                                                                           | journal `stateDirectory`               | Agent-session recovery capsule + ledger                                                                                    | `src/main/runtime/agent-session/records/agent-session-recovery-capsule.ts:32`, `...-automatic-ledger.ts:14`                                                                                                                          |
| `orca-worktree-removals.json`, `orca-workspace-cleanup-{progress,runs,scan}.json`, `orca-workspace-space-analysis.json`                                          | `userData`                             | Workspace cleanup bookkeeping                                                                                              | `src/main/workspaces/removal/worktree-removal-records.ts:10`, `src/main/workspaces/cleanup/*.ts:12-23`                                                                                                                               |
| `bot-look-around.json`, `bot-memory-salvage.json`, `bot-skill-copies.json`, `bot-tools.json`, `bot-access-requests-seen.json`, `bot.json`                        | bot folders                            | Bot sidecars                                                                                                               | `src/main/bots/*.ts` (see `json-state-files.txt`)                                                                                                                                                                                    |
| `browser-*.json` (session meta, site permissions/display, identity mode, route partition bindings, pending deletes, host client identity)                        | `userData`                             | Browser pane state                                                                                                         | `src/main/browser/**` (see list)                                                                                                                                                                                                     |
| `mobile-push-unregister-outbox.json`, `mobile-relay-revoke-outbox.json`, `mobile-ws-fallback-port.json`, `connector-turn-outbox.json`, `connector-host-key.json` | `userData`                             | Outboxes / ports / keys                                                                                                    | `src/main/runtime/push/push-unregister-outbox.ts:17`, `src/main/runtime/mobile-cloud-relay/pairing/relay-revoke-outbox.ts:22`, `src/main/runtime/rpc/transports/websocket/ws-fallback-port-store.ts:6`, `src/main/connector-cloud/*` |
| `crash-reports.json`, `main-thread-hang.json`, `gpu-fallback.json`, `http1-compatibility.json`, `emergency-update-policy.json`                                   | `userData`                             | Diagnostics / startup markers                                                                                              | `src/main/crash-reporting/reports/crash-report-store.ts:90` etc.                                                                                                                                                                     |

**Mobile compatibility (Phase 1 gate):** the RPC server's JSON files (`orca-devices.json`,
`orca-e2ee-keypair.json`, `mobile-ws-fallback-port.json`) are not SQLite. T06-T08 do not own them; the RPC task must
keep their exact format.

## 7. Process model summary (who writes, who reads)

| DB                   | Writer (process, thread)                                    | Readers                                           | Checkpointer                                          |
| -------------------- | ----------------------------------------------------------- | ------------------------------------------------- | ----------------------------------------------------- |
| profile-state        | main/`orcad`, worker thread `orca-profile-state-writer`     | short-lived read-only handles (main, CLI offline) | SQLite auto (1000 pages) + 8 MiB `journal_size_limit` |
| agent-session-domain | main/`orcad`, journal SQL writer worker thread              | reader-pool worker threads, scanner (read-only)   | checkpoint worker thread                              |
| orchestration        | main/`orcad` thread (sync)                                  | reader worker thread, checkpoint worker           | checkpoint worker thread                              |
| bot-items / bot-work | bots DB worker thread                                       | same worker                                       | SQLite auto                                           |
| agent-identities     | identity worker thread                                      | same                                              | SQLite auto                                           |
| session-search       | search worker thread (or in-process)                        | worker, read-only                                 | SQLite auto                                           |
| parse cache          | scanner service **child process**                           | same                                              | SQLite auto                                           |
| row caches           | per-owner (github cache: writer worker thread; others main) | same                                              | optional off-main worker                              |

Single-process assumption: nothing coordinates two Orca processes on one `userData` except the desktop single-instance
lock, `orcad.lock` and the profile-state access protocol. Rust must hold the same locks.

## 8. Open decisions and risks (for the coordinator)

1. **Orchestration oldest supported version.** v2..v49 migrations rebuild tables with legacy shapes. Recommend Rust
   supports v50..v56 in place and refuses older files with an upgrade message. Needs a decision.
2. **Orchestration has no write floor.** A newer Electron/Rust file would be opened and written blind. Recommend
   Rust adds a `schema_meta` write floor to orchestration in the same release it bumps the version.
3. **Concurrent Electron + Rust on one profile.** SQLite WAL allows it, but the application locks (`orcad.lock`, profile-state
   access dirs, journal initializer `link(2)` publish) must be honoured. Test with both builds alternating.
4. **`foreign_keys = ON` default** (rule 2) is easy to miss with `rusqlite` and would silently weaken cascades.
5. **Application SQL functions** exist only for TEMP triggers (4.4). Safe to omit; losing them removes live
   dock/crew notifications until the Rust side re-implements them with `update_hook`/`rusqlite::functions`.
6. **No iMessage reader exists** (2.1); T09's iMessage bullet needs a product decision, not a port.
7. **Search index has no `chmod`** (section 3): confirm that tightening to `0600` is acceptable.
8. **Measured numbers are not in this spec.** Hot-query ranking is by static call-site analysis, not runtime counts
   (see `hot-queries.md`); a counting wrapper on `SyncDatabase.prepare` is the follow-up for real frequencies.
