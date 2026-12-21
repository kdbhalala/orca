// Creates a synthetic Electron/TS profile-state.db + orca-github-cache.db with T08 data
// (settings, ui, repos, projects, worktreeMeta, split workspaceSession with pane layout tree,
// closedTerminalTabTombstonesByTabId, sshRemotePtyLeases, and GitHub PR/issue cache rows).
// Run: pnpm exec tsx rust/crates/orca-state/tests/ts_t08_helper.mts <profileDir> <profileId>
import { mkdirSync } from 'node:fs'
import { join } from 'node:path'

const [profileDir, profileId] = process.argv.slice(2)
if (!profileDir || !profileId) {
  console.error('usage: ts_t08_helper.mts <profileDir> <profileId>')
  process.exit(2)
}

mkdirSync(profileDir, { recursive: true })
const dbPath = join(profileDir, 'profile-state.db')
const dataFile = join(profileDir, 'orca-data.json')

const { openProfileStateDatabase } =
  await import('../../../../src/main/persistence/profile-state/database/profile-state-database.ts')
const { importProfileStateJson } =
  await import('../../../../src/main/persistence/profile-state/documents/profile-state-documents.ts')
const { openGitHubCacheRows } =
  await import('../../../../src/main/persistence/loading-store/github-cache/github-cache-database.ts')

const now = 1_700_000_100_000
const { db } = openProfileStateDatabase(dbPath, profileId)
importProfileStateJson(
  db,
  JSON.stringify({
    settings: {
      defaultTuiAgent: 'claude',
      customCohortFlag: true
    },
    ui: {
      sidebarOpen: false,
      rightSidebarWidth: 320
    },
    repos: [{ id: 'repo-1', displayName: 'orca-ts', connectionId: null, worktreeBaseRef: 'main' }],
    projects: [{ id: 'proj-1', name: 'Orca TS' }],
    projectGroups: [
      {
        id: 'grp-1',
        name: 'Work',
        parentPath: null,
        parentGroupId: null,
        createdFrom: 'manual',
        isCollapsed: false
      }
    ],
    folderWorkspaces: [],
    worktreeMeta: {
      'wt-1': { displayName: 'main', archived: false }
    },
    sshTargets: [],
    workspaceSession: {
      activeRepoId: 'repo-1',
      activeWorktreeId: 'wt-1',
      activeTabId: 'tab-live',
      tabsByWorktree: {
        'wt-1': [
          { id: 'tab-live', ptyId: 'pty-1', title: 'Live Shell' },
          { id: 'tab-closed', ptyId: 'pty-dead', title: 'Should Be Fenced' }
        ]
      },
      terminalLayoutsByTabId: {
        'tab-live': {
          root: {
            type: 'split',
            direction: 'vertical',
            first: { type: 'leaf', leafId: 'leaf-a' },
            second: { type: 'leaf', leafId: 'leaf-b' }
          },
          activeLeafId: 'leaf-a',
          ptyIdsByLeafId: { 'leaf-a': 'pty-1', 'leaf-b': 'pty-2' },
          titlesByLeafId: { 'leaf-a': 'Editor', 'leaf-b': 'Server' }
        },
        'tab-closed': {
          root: { type: 'leaf', leafId: 'leaf-closed' },
          activeLeafId: 'leaf-closed'
        }
      },
      closedTerminalTabTombstonesByTabId: {
        'tab-closed': {
          closedAt: now - 1000,
          worktreeId: 'wt-1',
          reason: 'user'
        }
      }
    },
    sshRemotePtyLeases: [
      {
        ptyId: 'ssh-pty-live',
        targetId: 'ssh-1',
        tabId: 'tab-live',
        leafId: 'leaf-a',
        state: 'active'
      },
      { ptyId: 'ssh-pty-stale', targetId: 'ssh-1', state: 'terminated' }
    ]
  }),
  { now: () => now }
)
db.close()

const gh = openGitHubCacheRows(dataFile)
gh.write([
  {
    key: 'pr\u0000owner/repo#42',
    json: JSON.stringify({ number: 42, title: 'TS PR', updatedAt: now })
  },
  {
    key: 'issue\u0000owner/repo#7',
    json: JSON.stringify({ number: 7, title: 'TS Issue', updatedAt: now })
  }
])
gh.close()
