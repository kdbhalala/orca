// Regenerate the embedded shell scripts from the Electron templates: `bun rust/crates/orca-pty/assets/shell/generate.ts`
import { writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { buildLocalShellReadyWrapperFiles } from '../../../../../src/main/providers/local-pty/local-pty-shell-ready-wrapper-fileset'
import { SHELL_READY_MARKER_ESCAPED } from '../../../../../src/main/providers/local-pty/local-pty-shell-ready-marker'
import { getFishShellReadyInitCommand } from '../../../../../src/main/pty/shell-startup/shell-templates'
import {
  getPowerShellOsc133Bootstrap,
  getPowerShellOsc133StartupCommandMark
} from '../../../../../src/main/pty/shell-startup/powershell-osc133-bootstrap'
import { getFishClaudeShellFunction } from '../../../../../src/shared/shell/launch/agents/claude-shell-function'
import { getFishCodexShellLaunchPreflight } from '../../../../../src/shared/shell/launch/agents/codex-shell-function'
import { WSL_GUEST_ROOT_MARKER_COMMAND } from '../../../../../src/shared/shell/wsl/wsl-guest-root-marker'
import {
  buildWslInteractiveLoginShellCommand,
  buildWslLoginShellCommand
} from '../../../../../src/shared/shell/wsl/wsl-login-shell-command'

const files = new Map(buildLocalShellReadyWrapperFiles(''))
const file = (path: string): string => {
  const content = files.get(path)
  if (!content) {
    throw new Error(`missing wrapper ${path}`)
  }
  return content
}
const assets: Record<string, string> = {
  'zshenv.zsh': file('/zsh/.zshenv'),
  'zsh-wrapper-marker': file('/zsh/.orca-shell-wrapper'),
  'rcfile.bash': file('/bash/rcfile'),
  'vendor-conf.fish': file('/fish-xdg-data/fish/vendor_conf.d/orca-shell-integration.fish'),
  'sh-env.sh': file('/sh/env'),
  'startup.fish': `${getFishShellReadyInitCommand(SHELL_READY_MARKER_ESCAPED, true, true)}\n${getFishCodexShellLaunchPreflight()}${getFishClaudeShellFunction()}`,
  'bootstrap.ps1': getPowerShellOsc133Bootstrap(),
  'startup-mark.ps1': getPowerShellOsc133StartupCommandMark(),
  'wsl-interactive.sh': `${WSL_GUEST_ROOT_MARKER_COMMAND} && ${buildWslInteractiveLoginShellCommand()}`,
  'wsl-captured.sh': buildWslLoginShellCommand('__ORCA_COMMAND__')
}
for (const [name, content] of Object.entries(assets)) {
  writeFileSync(join(import.meta.dirname, name), content)
}
