// The Rust app installs hooks into the same user-global files as this app, so both must write
// identical bytes. Regenerate with: ORCA_UPDATE_RUST_HOOK_ASSETS=1 pnpm test <this file>
import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import { getClaudeManagedHookPlan } from '../../claude/hooks/claude-managed-hook-events'
import {
  getInstalledManagedEventHookForms,
  getManagedEventHook
} from '../../claude/hooks/claude-managed-event-hook'
import { getManagedScript as getClaudeScript } from '../../claude/hooks/hook-script'
import { CLAUDE_HOOK_SETTINGS } from '../../claude/hooks/hook-settings'
import { CLAUDE_HOOK_EVENT_FIRST_VERSIONS } from '../../claude/cli-capabilities/claude-hook-event-versions'
import { buildCodexHookCommand } from '../../codex/hooks/definitions/codex-hook-command-form'
import {
  buildCodexManagedHook,
  CODEX_EVENTS,
  CODEX_EVENT_LABEL,
  computeOrcaCodexHookHashes
} from '../../codex/hooks/definitions/codex-hook-definition'
import { getManagedScript as getCodexScript } from '../../codex/hooks/definitions/codex-hook-script'

const ASSETS = join(__dirname, '../../../../rust/crates/orca-agents/src/install/assets')
// Every event the newest Claude knows, so the table also names each one's first version.
const NEWEST = '999.0.0'

function manifest(): string {
  const script = '/h/.orca/agent-hooks/claude-hook.sh'
  const hook = (event: string) => getManagedEventHook(event, script, CLAUDE_HOOK_SETTINGS, null)
  const codexCommand = buildCodexHookCommand('/h/.orca/agent-hooks/codex-hook.sh', 'linux')
  const hashes = computeOrcaCodexHookHashes(codexCommand)
  const sessionEndGate: Record<string, string> = { SessionEnd: '2.1.261' }
  return `${JSON.stringify(
    {
      claude: getClaudeManagedHookPlan(NEWEST).install.map((event) => ({
        event: event.eventName,
        matcher: event.definition.matcher ?? null,
        since:
          sessionEndGate[event.eventName] ??
          CLAUDE_HOOK_EVENT_FIRST_VERSIONS[
            event.eventName as keyof typeof CLAUDE_HOOK_EVENT_FIRST_VERSIONS
          ],
        hook: hook(event.eventName),
        previous:
          getInstalledManagedEventHookForms(event.eventName, script, CLAUDE_HOOK_SETTINGS, null)[1]
            ?.command ?? null
      })),
      codex: CODEX_EVENTS.map((event) => ({
        event,
        label: CODEX_EVENT_LABEL[event],
        hook: buildCodexManagedHook(codexCommand, event),
        hash: hashes[CODEX_EVENT_LABEL[event]]
      }))
    },
    null,
    2
  )}\n`
}

describe.skipIf(process.platform === 'win32')('Rust hook assets', () => {
  it('match what this app writes', () => {
    const expected = {
      'claude-hook.sh': getClaudeScript('posix', {
        source: 'claude',
        skipExternalClaudeHooks: true,
        decidesPreToolUse: true
      }),
      'codex-hook.sh': getCodexScript('posix'),
      'plan.json': manifest()
    }
    for (const [name, content] of Object.entries(expected)) {
      if (process.env.ORCA_UPDATE_RUST_HOOK_ASSETS) {
        writeFileSync(join(ASSETS, name), content)
      }
      expect(readFileSync(join(ASSETS, name), 'utf8'), name).toBe(content)
    }
  })
})
