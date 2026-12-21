// Creates a synthetic Electron/TS profile-state.db (or verifies one written by Rust).
// Run: pnpm exec tsx rust/crates/orca-state/tests/ts_db_helper.mts create <dbPath> <profileId>
//      pnpm exec tsx rust/crates/orca-state/tests/ts_db_helper.mts read <dbPath> <profileId>
import { mkdirSync } from 'node:fs'
import { dirname } from 'node:path'

const [mode, dbPath, profileId] = process.argv.slice(2)
if (!mode || !dbPath || !profileId) {
  console.error('usage: ts_db_helper.mts <create|read> <dbPath> <profileId>')
  process.exit(2)
}

const { openProfileStateDatabase, openProfileStateDatabaseReadOnly } =
  await import('../../../../src/main/persistence/profile-state/database/profile-state-database.ts')
const { importProfileStateJson, readProfileStateSnapshot } =
  await import('../../../../src/main/persistence/profile-state/documents/profile-state-documents.ts')
const { writeProfileStateDomains } =
  await import('../../../../src/main/persistence/profile-state/documents/profile-state-domain-writes.ts')

if (mode === 'create') {
  mkdirSync(dirname(dbPath), { recursive: true })
  const { db } = openProfileStateDatabase(dbPath, profileId)
  const initial = {
    settings: {
      defaultTuiAgent: 'claude',
      disabledTuiAgents: ['aider'],
      agentStatusHooksEnabled: false,
      theme: 'dark'
    },
    repos: [
      {
        id: 'repo-1',
        displayName: 'orca-test',
        connectionId: null,
        worktreeBaseRef: 'main'
      }
    ],
    projects: [
      {
        id: 'proj-1',
        name: 'Orca Test Project',
        path: '/tmp/orca-test'
      }
    ],
    projectGroups: [
      {
        id: 'grp-1',
        name: 'Default',
        parentPath: null,
        parentGroupId: null,
        createdFrom: 'manual',
        isCollapsed: false
      }
    ],
    folderWorkspaces: [
      {
        id: 'fw-1',
        projectGroupId: 'grp-1',
        projectId: 'proj-1',
        name: 'Docs Folder',
        folderPath: '/tmp/docs-folder',
        connectionId: null,
        executionHostId: null,
        isArchived: false,
        isUnread: false,
        isPinned: true
      }
    ],
    worktreeMeta: {
      'wt-1': { displayName: 'main-wt', archived: false },
      'wt-2': { displayName: 'feat-wt', archived: false }
    },
    workspaceSession: {
      activeRepoId: 'repo-1',
      activeWorktreeId: 'wt-1',
      tabsByWorktree: {
        'wt-1': [{ id: 'tab-1', title: 'Shell' }],
        'wt-2': [{ id: 'tab-2', title: 'Tests' }]
      }
    },
    automationRuns: [
      { id: 'run-1', status: 'succeeded', startedAt: 1700000000000 },
      { id: 'run-2', status: 'running', startedAt: 1700000005000 }
    ]
  }
  const rev = importProfileStateJson(db, JSON.stringify(initial), { now: () => 1700000010000 })
  // Rewrite split domains via writeProfileStateDomains so split parts tables are populated.
  writeProfileStateDomains(db, {
    expectedRevision: rev,
    replacements: [
      {
        domain: 'worktreeMeta',
        payload: JSON.stringify(initial.worktreeMeta),
        now: () => 1700000011000
      },
      {
        domain: 'workspaceSession',
        payload: JSON.stringify(initial.workspaceSession),
        now: () => 1700000011000
      }
    ]
  })
  db.close()
} else if (mode === 'read') {
  const { db } = openProfileStateDatabaseReadOnly(dbPath, profileId)
  const snapshot = readProfileStateSnapshot(db)
  console.log(JSON.stringify({ revision: snapshot.revision, state: JSON.parse(snapshot.json) }))
  db.close()
} else {
  console.error(`unknown mode: ${mode}`)
  process.exit(2)
}
