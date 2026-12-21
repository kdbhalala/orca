// Pairs the repo's TS E2EE v2 client with a running Rust orcad and measures terminal.subscribe latency.
// Usage: bun mobile-e2e.ts <pairing-url> [cipher] [--hold-ms N]
import { createPairedE2EEClientHandshake } from '../../../../../src/shared/remote-runtime/e2ee/paired-e2ee-client-handshake'
import { NODE_PAIRED_E2EE_PRIMITIVES } from '../../../../../src/shared/remote-runtime/e2ee/node/paired-e2ee-node-primitives'
import { NODE_COMPRESSED_FRAME_CODEC } from '../../../../../src/shared/remote-runtime/e2ee/node/paired-e2ee-node-compressed-frame'
import { inflateCompressedFrame } from '../../../../../src/shared/remote-runtime/e2ee/paired-e2ee-compressed-frame'
import { PairedE2EEV2PhysicalChannel } from '../../../../../src/shared/remote-runtime/relay/client/paired-e2ee-v2-physical-channel'
import { randomBytes } from 'node:crypto'

const [url, cipherArg = 'aes-256-gcm'] = process.argv.slice(2)
const idleOnly = process.argv.includes('--idle')
const holdMs = Number(process.argv[process.argv.indexOf('--hold-ms') + 1]) || 0
const offer = JSON.parse(Buffer.from(new URL(url).searchParams.get('code')!, 'base64url').toString())
const ciphers = cipherArg === 'xsalsa20-poly1305' ? ['xsalsa20-poly1305'] : ['aes-256-gcm', 'xsalsa20-poly1305']

async function connect(token: string) {
  const socket = new WebSocket(offer.endpoint)
  socket.binaryType = 'arraybuffer'
  const pending = new Map<string, (m: any) => void>()
  const streams = new Map<string, (m: any) => void>()
  let ready!: () => void
  let fail!: (e: Error) => void
  const authenticated = new Promise<void>((res, rej) => ((ready = res), (fail = rej)))
  const channel = new PairedE2EEV2PhysicalChannel({
    handshake: createPairedE2EEClientHandshake({
      primitives: NODE_PAIRED_E2EE_PRIMITIVES,
      hostPublicKeyB64: offer.publicKeyB64,
      framing: 'v2',
      transport: 'direct',
      ciphers: ciphers as any
    }),
    socket: socket as any,
    credential: { kind: 'token', deviceToken: token },
    decodeBinary: (raw) => new Uint8Array(raw as ArrayBuffer),
    inflateFrame: (f) => inflateCompressedFrame(f, NODE_COMPRESSED_FRAME_CODEC),
    onAuthenticated: () => ready(),
    onText: (text) => {
      const m = JSON.parse(text)
      if (m.streaming) streams.get(m.id)?.(m.result)
      else pending.get(m.id)?.(m)
    },
    onBinary: () => {},
    onError: (e) => fail(e)
  })
  socket.onmessage = (ev) => void channel.handleMessage(ev.data)
  await new Promise<void>((res, rej) => ((socket.onopen = () => res()), (socket.onerror = () => rej(new Error('ws error')))))
  channel.start()
  await authenticated
  let n = 0
  const call = (method: string, params: object = {}) =>
    new Promise<any>((res) => {
      const id = `r${++n}`
      pending.set(id, res)
      channel.sendText(JSON.stringify({ id, deviceToken: token, method, params }))
    })
  const subscribe = (params: object, onFrame: (f: any) => void) => {
    const id = `s${++n}`
    streams.set(id, onFrame)
    const sentAt = performance.now()
    channel.sendText(JSON.stringify({ id, deviceToken: token, method: 'terminal.subscribe', params }))
    return sentAt
  }
  return { call, subscribe, close: () => socket.close() }
}

const out: Record<string, unknown> = { cipher: cipherArg }
const t0 = performance.now()
const c = await connect(offer.deviceToken)
out.pairAndAuthMs = +(performance.now() - t0).toFixed(1)
const status = await c.call('status.get')
if (idleOnly) {
  console.log(JSON.stringify({ authenticated: true, pairAndAuthMs: out.pairAndAuthMs }))
  await new Promise((r) => setTimeout(r, holdMs))
  process.exit(0)
}
out.capabilities = status.result.capabilities
const newToken = randomBytes(24).toString('hex')
out.exchange = (await c.call('pairing.exchangeTicket', { deviceToken: newToken })).ok
const created = await c.call('terminal.create', {})
const handle = created.result.terminal.handle
let firstData = 0
let firstFrame = 0
let sawEcho = 0
const marker = 'orca-e2e-' + randomBytes(4).toString('hex')
let sent = 0
const subAt = c.subscribe({ terminal: handle, client: { id: 'e2e', type: 'mobile' } }, (f) => {
  if (!firstFrame) firstFrame = performance.now()
  if (f.type === 'data' && !firstData) firstData = performance.now()
  if (f.type === 'data' && f.chunk.includes(marker) && !sawEcho && sent) sawEcho = performance.now()
})
await new Promise((r) => setTimeout(r, 800))
sent = performance.now()
await c.call('terminal.send', { terminal: handle, text: `echo ${marker}`, enter: true })
await new Promise((r) => setTimeout(r, 800))
out.firstFrameMs = firstFrame ? +(firstFrame - subAt).toFixed(1) : null
out.firstOutputMs = firstData ? +(firstData - subAt).toFixed(1) : null
out.echoRoundTripMs = sawEcho ? +(sawEcho - sent).toFixed(1) : null
// Reconnect with the exchanged token: the pairing token must now be retired.
const c2 = await connect(newToken)
out.reconnectWithExchangedToken = (await c2.call('status.get')).ok
c2.close()
let oldOk = true
try { const c3 = await connect(offer.deviceToken); c3.close() } catch { oldOk = false }
out.pairingTokenRetired = !oldOk
if (holdMs) { out.held = true; console.log(JSON.stringify(out)); await new Promise((r) => setTimeout(r, holdMs)) }
else console.log(JSON.stringify(out))
c.close()
process.exit(0)
