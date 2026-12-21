/**
 * Generates rust/spec/rpc/methods.json from the TypeScript RPC registry.
 *
 *   pnpm exec tsx rust/spec/rpc/generate-catalog.mts [--check]
 *
 * Source of truth: ALL_RPC_METHODS in src/main/runtime/rpc/methods/rpc-method-registry.ts (the same
 * registry `pnpm verify:rpc-params-catalog` reads). The registry is bundled with esbuild the same way
 * that script does, so every method a build can register is listed.
 */
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync, existsSync } from 'node:fs'
import { createRequire } from 'node:module'
import path from 'node:path'
import * as esbuild from 'esbuild'

const REPO = path.resolve(import.meta.dirname, '../../..')
const OUT_JSON = path.join(import.meta.dirname, 'methods.json')
const RPC = path.join(REPO, 'src/main/runtime/rpc')

const PHASE1_SUBSYSTEMS: Record<string, string[]> = {
  core: [
    'status', 'runtime', 'runtimeEnvironment', 'environment', 'host', 'desktop', 'orcad', 'pairing',
    'mobileRelay', 'mobileWeb', 'notifications', 'clipboard', 'preflight', 'diagnostics', 'stats',
    'usage', 'updater', 'reference', 'linkPreview', 'markdown', 'ui', 'layout', 'sidebarInputs',
    'sidebarSession', 'agentHooks', 'network', 'workspacePorts', 'ssh', 'managedServer', 'managedRuntime'
  ],
  workspaces: [
    'repo', 'project', 'projectHostSetup', 'projectGroup', 'folderWorkspace', 'worktree',
    'workspaceCleanup'
  ],
  terminals: ['terminal', 'terminalDaemon', 'session'],
  git: ['git'],
  files: ['files'],
  settings: ['settings']
}
const PHASE4_SUBSYSTEMS: Record<string, string[]> = {
  browser: ['browser', 'desktopBrowserBridge'],
  agents: [
    'agent', 'agentSession', 'agentSessionAttachment', 'agentActivity', 'agentTeams', 'agentCliUpdate',
    'nativeChat', 'aiVault', 'orchestration', 'automation', 'artifacts', 'skills', 'plugins',
    'pairedServerAsks', 'computer', 'speech', 'emulator'
  ],
  bots: ['bots', 'botShare', 'sharedBots', 'webhooks', 'connector', 'mcpServers'],
  integrations: [
    'github', 'gitlab', 'bitbucket', 'hostedReview', 'linear', 'jira', 'google', 'accounts', 'orcaAccount'
  ]
}

function classify(name: string): { phase: 1 | 4; subsystem: string } {
  const ns = name.split('.')[0]!
  for (const [subsystem, list] of Object.entries(PHASE1_SUBSYSTEMS)) {
    if (list.includes(ns)) return { phase: 1, subsystem }
  }
  for (const [subsystem, list] of Object.entries(PHASE4_SUBSYSTEMS)) {
    if (list.includes(ns)) return { phase: 4, subsystem }
  }
  return { phase: 4, subsystem: 'unclassified' }
}

function bundle(): Record<string, any> {
  const root = path.join(REPO, 'out')
  mkdirSync(root, { recursive: true })
  const dir = mkdtempSync(path.join(root, 'rpc-catalog-'))
  try {
    const entry = path.join(dir, 'entry.ts')
    const rel = (p: string) => JSON.stringify(path.relative(dir, p).split(path.sep).join('/'))
    writeFileSync(
      entry,
      [
        `export { ALL_RPC_METHODS } from ${rel(path.join(RPC, 'methods/rpc-method-registry.ts'))}`,
        `export { denyRpcMethodForCaller } from ${rel(path.join(RPC, 'callers/rpc-caller-scope.ts'))}`,
        `export { MOBILE_RPC_METHOD_ROUTES } from ${rel(path.join(RPC, 'server/runtime-rpc-mobile-method-routing.ts'))}`,
        `export { RUNTIME_PASSTHROUGH_CODES } from ${rel(path.join(RPC, 'runtime-passthrough-codes.ts'))}`,
        `export { teammateMethodClass } from ${rel(path.join(REPO, 'src/main/bots/team-share/teammate-rules.ts'))}`,
        `export { z } from 'zod'`
      ].join('\n')
    )
    const outfile = path.join(dir, 'bundle.cjs')
    esbuild.buildSync({
      entryPoints: [entry],
      bundle: true,
      platform: 'node',
      format: 'cjs',
      outfile,
      logLevel: 'error',
      packages: 'external',
      define: { ORCA_SIDEBAR_INPUTS: '"main"', ORCA_LAYOUT_OWNER: '"main"' }
    })
    process.env.ORCA_LAYOUT_OWNER_RESOLVED = 'main'
    return createRequire(import.meta.url)(outfile)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

// Codes the dispatcher and admission prologue emit themselves, read from source so they cannot drift.
function dispatcherCodes(): string[] {
  const files = [
    'dispatch/rpc-request-admission-prologue.ts',
    'responses/rpc-response.ts',
    'responses/dispatcher-error-response.ts'
  ]
  const codes = new Set<string>(['runtime_error', 'invalid_argument', 'method_not_found'])
  for (const f of files) {
    const src = readFileSync(path.join(RPC, f), 'utf8')
    for (const m of src.matchAll(/errorResponse\([^)]*?'([a-z][a-z0-9_]+)'/gs)) codes.add(m[1]!)
  }
  codes.delete('data')
  return [...codes].sort()
}

function jsonSchema(z: any, schema: unknown): unknown {
  if (schema === null) return null
  try {
    return z.toJSONSchema(schema, { io: 'input', unrepresentable: 'any', cycles: 'ref', reused: 'inline' })
  } catch (error) {
    return { 'x-unrepresentable': String((error as Error).message).slice(0, 200) }
  }
}

function main(): void {
  const check = process.argv.includes('--check')
  const b = bundle()
  const { z, denyRpcMethodForCaller: deny, teammateMethodClass: teammateClass } = b
  const mobileRoutes: Map<string, unknown> = b.MOBILE_RPC_METHOD_ROUTES
  const passthrough: Set<string> = b.RUNTIME_PASSTHROUGH_CODES
  const known = new Set<string>([...passthrough, ...dispatcherCodes()])

  const scopes = {
    owner: { kind: 'owner' },
    runtimePaired: { kind: 'runtime-paired', grants: [] },
    runtimePairedDesktopControl: { kind: 'runtime-paired', grants: ['desktop-control'] },
    mobile: { kind: 'mobile' },
    mobileDelegated: { kind: 'mobile', delegated: true },
    botShareChats: { kind: 'bot-share', botId: 'b', accountId: 'a' },
    botShareWorkspace: { kind: 'bot-share', botId: 'b', accountId: 'a', workspaceTier: true }
  } as const
  const allowed = (scope: unknown, m: any) => deny(scope, m.name, m.permission, m.share) === null

  const methods = [...b.ALL_RPC_METHODS]
    .sort((x: any, y: any) => (x.name < y.name ? -1 : 1))
    .map((m: any) => {
      const handlerSrc = String(m.handler)
      const errorCodes = ['invalid_argument', 'method_not_found', 'runtime_error', 'forbidden']
        .concat([...known].filter((c) => handlerSrc.includes(`'${c}'`) || handlerSrc.includes(`"${c}"`)))
      const share = m.share === 'not-shared' ? 'not-shared' : (m.share?.kind ?? null)
      return {
        name: m.name,
        ...classify(m.name),
        kind: m.stream === true ? 'stream' : 'unary',
        permission: m.permission,
        share,
        requires:
          m.requires === undefined
            ? null
            : typeof m.requires === 'string' || Array.isArray(m.requires)
              ? m.requires
              : 'dynamic',
        orchestrationAccess: m.orchestrationAccess !== undefined,
        answersLayoutWrite: m.answersLayoutWrite === true,
        paramsSchema: jsonSchema(z, m.params),
        // ponytail: handlers return unvalidated values; no result schema exists in TS. Goldens fill gaps.
        resultSchema: null,
        errorCodes: [...new Set(errorCodes)].sort(),
        errorCodesNote: 'universal dispatcher codes plus passthrough codes whose literal appears in the handler body (heuristic)',
        callers: {
          desktop: allowed(scopes.owner, m),
          cli: allowed(scopes.owner, m),
          agent: allowed(scopes.owner, m) || allowed(scopes.runtimePaired, m),
          mobile: allowed(scopes.mobile, m),
          'bot-share': allowed(scopes.botShareChats, m) || allowed(scopes.botShareWorkspace, m)
        },
        callerDetail: {
          runtimePaired: allowed(scopes.runtimePaired, m),
          runtimePairedWithDesktopControl: allowed(scopes.runtimePairedDesktopControl, m),
          mobileDelegated: allowed(scopes.mobileDelegated, m),
          botShareChatsOnly: allowed(scopes.botShareChats, m),
          botShareWorkspaceTier: allowed(scopes.botShareWorkspace, m),
          teammateMethodClass: teammateClass(m.name),
          mobileRouted: mobileRoutes.has(m.name)
        }
      }
    })

  const doc = {
    generatedBy: 'rust/spec/rpc/generate-catalog.mts',
    source: 'src/main/runtime/rpc/methods/rpc-method-registry.ts#ALL_RPC_METHODS',
    count: methods.length,
    unaryCount: methods.filter((m) => m.kind === 'unary').length,
    streamCount: methods.filter((m) => m.kind === 'stream').length,
    mobileAllowlistCount: mobileRoutes.size,
    mobileAllowlistNotInRegistry: [...mobileRoutes.keys()].filter(
      (n) => !methods.some((m) => m.name === n)
    ),
    errorEnvelope: {
      shape: '{ id, ok:false, error:{ code, message, data? }, _meta:{ runtimeId } }',
      dispatcherCodes: dispatcherCodes(),
      passthroughCodes: [...passthrough].sort()
    },
    methods
  }
  const text = `${JSON.stringify(doc, null, 2)}\n`
  if (check) {
    const current = existsSync(OUT_JSON) ? readFileSync(OUT_JSON, 'utf8') : ''
    if (current !== text) {
      console.error('rust/spec/rpc/methods.json is out of date; regenerate it')
      process.exitCode = 1
    }
    return
  }
  writeFileSync(OUT_JSON, text)
  console.log(`wrote ${path.relative(REPO, OUT_JSON)}: ${methods.length} methods`)
}

main()
