// Pairs the repo's TS E2EE v2 client with a running Rust orcad and checks binary channels, device-key auth, and restart-and-resume pairing.
// Usage:
//   bun mobile-e2e.ts <pairing-url> [cipher] [--hold-ms N] [--idle]
//   bun mobile-e2e.ts --orcad <path-to-orcad> --data-dir <temp-dir> [cipher]
import { createPairedE2EEClientHandshake } from '../../../../../src/shared/remote-runtime/e2ee/paired-e2ee-client-handshake'
import { NODE_PAIRED_E2EE_PRIMITIVES } from '../../../../../src/shared/remote-runtime/e2ee/node/paired-e2ee-node-primitives'
import { NODE_COMPRESSED_FRAME_CODEC } from '../../../../../src/shared/remote-runtime/e2ee/node/paired-e2ee-node-compressed-frame'
import { inflateCompressedFrame } from '../../../../../src/shared/remote-runtime/e2ee/paired-e2ee-compressed-frame'
import { PairedE2EEV2PhysicalChannel } from '../../../../../src/shared/remote-runtime/relay/client/paired-e2ee-v2-physical-channel'
import {
  BinaryChannelOpcode,
  RUNTIME_BINARY_CHANNELS_CAPABILITY,
  decodeBinaryChannelFrame,
  encodeBinaryChannelFrame
} from '../../../../../src/shared/remote-runtime/protocol/runtime-binary-channel'
import {
  TerminalStreamOpcode,
  decodeTerminalStreamFrame,
  encodeTerminalStreamFrame,
  encodeTerminalStreamText
} from '../../../../../src/shared/terminal/stream/terminal-stream-protocol'
import { encodeDeviceProofMessage } from '../../../../../src/shared/remote-runtime/pairing/device-key-proof'
import { generateKeyPairSync, randomBytes, sign as ed25519Sign } from 'node:crypto'
import { spawn, type ChildProcess } from 'node:child_process'
import { readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'

const args = process.argv.slice(2)
function flagValue(name: string): string | undefined {
  const i = args.indexOf(name)
  return i >= 0 ? args[i + 1] : undefined
}
const orcadBin = flagValue('--orcad')
const dataDir = flagValue('--data-dir')
const idleOnly = args.includes('--idle')
const holdMs = Number(flagValue('--hold-ms')) || 0
const cipherArg = args.find((a) => a === 'xsalsa20-poly1305' || a === 'aes-256-gcm') ?? 'aes-256-gcm'
const ciphers =
  cipherArg === 'xsalsa20-poly1305' ? ['xsalsa20-poly1305'] : ['aes-256-gcm', 'xsalsa20-poly1305']

function parseOffer(url: string) {
  return JSON.parse(Buffer.from(new URL(url).searchParams.get('code')!, 'base64url').toString())
}

function makeDeviceKey() {
  const { publicKey, privateKey } = generateKeyPairSync('ed25519')
  const rawPub = publicKey.export({ type: 'spki', format: 'der' }).subarray(-32)
  return {
    publicKeyB64: rawPub.toString('base64'),
    signProof(purpose: 'auth' | 'register', transcriptHashB64: string): string {
      const msg = encodeDeviceProofMessage(purpose, Buffer.from(transcriptHashB64, 'base64'))
      return ed25519Sign(null, msg, privateKey).toString('base64')
    }
  }
}

type Cred =
  | { kind: 'token'; deviceToken: string }
  | { kind: 'device-key'; deviceId: string; signProof: (t: string) => string }

async function connect(endpoint: string, hostPublicKeyB64: string, cred: Cred) {
  const socket = new WebSocket(endpoint)
  socket.binaryType = 'arraybuffer'
  const pending = new Map<string, (m: any) => void>()
  const streams = new Map<string, (m: any) => void>()
  const channelHandlers = new Map<number, (payload: Uint8Array) => void>()
  let ready!: () => void
  let fail!: (e: Error) => void
  const authenticated = new Promise<void>((res, rej) => ((ready = res), (fail = rej)))
  const channel = new PairedE2EEV2PhysicalChannel({
    handshake: createPairedE2EEClientHandshake({
      primitives: NODE_PAIRED_E2EE_PRIMITIVES,
      hostPublicKeyB64,
      framing: 'v2',
      transport: 'direct',
      v2TokenCapabilities: true,
      ciphers: ciphers as any
    }),
    socket: socket as any,
    credential: cred,
    clientCapabilities: [RUNTIME_BINARY_CHANNELS_CAPABILITY],
    decodeBinary: (raw) => new Uint8Array(raw as ArrayBuffer),
    inflateFrame: (f) => inflateCompressedFrame(f, NODE_COMPRESSED_FRAME_CODEC),
    onAuthenticated: () => ready(),
    onText: (text) => {
      const m = JSON.parse(text)
      if (m.streaming) streams.get(m.id)?.(m.result)
      else pending.get(m.id)?.(m)
    },
    onBinary: (bytes) => {
      const ch = decodeBinaryChannelFrame(bytes)
      if (ch && ch.opcode === BinaryChannelOpcode.Data) {
        channelHandlers.get(ch.channel)?.(ch.payload)
      }
    },
    onError: (e) => fail(e)
  })
  socket.onmessage = (ev) => void channel.handleMessage(ev.data)
  await new Promise<void>(
    (res, rej) => ((socket.onopen = () => res()), (socket.onerror = () => rej(new Error('ws error'))))
  )
  channel.start()
  await authenticated
  let n = 0
  const call = (method: string, params: object = {}) =>
    new Promise<any>((res) => {
      const id = `r${++n}`
      pending.set(id, res)
      channel.sendText(JSON.stringify({ id, method, params }))
    })
  const subscribeBinary = (
    binaryChannel: number,
    params: object,
    onTextFrame: (f: any) => void,
    onTermFrame: (f: ReturnType<typeof decodeTerminalStreamFrame>) => void
  ) => {
    const id = `s${++n}`
    streams.set(id, onTextFrame)
    channelHandlers.set(binaryChannel, (payload) => onTermFrame(decodeTerminalStreamFrame(payload)))
    const sentAt = performance.now()
    channel.sendText(
      JSON.stringify({
        id,
        method: 'terminal.subscribe',
        binaryChannel,
        params: { ...params, capabilities: { terminalBinaryStream: 1 } }
      })
    )
    return sentAt
  }
  const sendChannelData = (binaryChannel: number, payload: Uint8Array) =>
    channel.sendBinary(encodeBinaryChannelFrame({ opcode: BinaryChannelOpcode.Data, channel: binaryChannel, payload }))
  const closeChannel = (binaryChannel: number) =>
    channel.sendBinary(
      encodeBinaryChannelFrame({ opcode: BinaryChannelOpcode.Close, channel: binaryChannel, payload: new Uint8Array() })
    )
  return {
    call,
    subscribeBinary,
    sendChannelData,
    closeChannel,
    transcriptHashB64: () => channel.getTranscriptHashB64()!,
    close: () => socket.close()
  }
}

async function runBinaryTerminalCheck(c: Awaited<ReturnType<typeof connect>>, channelNum = 1) {
  const created = await c.call('terminal.create', {})
  if (!created.ok) throw new Error(`terminal.create failed: ${JSON.stringify(created)}`)
  const handle = created.result.terminal.handle
  const marker = 'orca-bin-' + randomBytes(4).toString('hex')
  let streamId = 0
  let firstTextAt = 0
  let sawSnapshotStart = false
  let sawSnapshotEnd = false
  let sawEnd = false
  let firstBinaryOutputAt = 0
  let sawEcho = 0
  let sentAt = 0
  let outputText = ''
  const subAt = c.subscribeBinary(
    channelNum,
    { terminal: handle, client: { id: 'e2e', type: 'mobile' } },
    (f) => {
      if (!firstTextAt) firstTextAt = performance.now()
      if (f.type === 'subscribed') streamId = f.streamId
      if (f.type === 'end') sawEnd = true
    },
    (frame) => {
      if (!frame) return
      if (frame.opcode === TerminalStreamOpcode.SnapshotStart) sawSnapshotStart = true
      if (frame.opcode === TerminalStreamOpcode.SnapshotEnd) sawSnapshotEnd = true
      if (frame.opcode === TerminalStreamOpcode.Output) {
        if (!firstBinaryOutputAt) firstBinaryOutputAt = performance.now()
        const text = Buffer.from(frame.payload).toString('utf8')
        outputText += text
        if (outputText.includes(marker) && !sawEcho && sentAt) sawEcho = performance.now()
      }
    }
  )
  await new Promise((r) => setTimeout(r, 800))
  sentAt = performance.now()
  if (!streamId) throw new Error('missing streamId from subscribed frame')
  c.sendChannelData(
    channelNum,
    encodeTerminalStreamFrame({
      opcode: TerminalStreamOpcode.Input,
      streamId,
      seq: 0,
      payload: encodeTerminalStreamText(`echo ${marker}\r`)
    })
  )
  await new Promise((r) => setTimeout(r, 800))
  c.closeChannel(channelNum)
  await new Promise((r) => setTimeout(r, 200))
  await c.call('terminal.close', { terminal: handle })
  if (!sawSnapshotStart || !sawSnapshotEnd || !sawEcho || !sawEnd) {
    throw new Error(
      `binary terminal check failed: start=${sawSnapshotStart} endSnap=${sawSnapshotEnd} echo=${Boolean(sawEcho)} end=${sawEnd}`
    )
  }
  return {
    binarySnapshotOk: sawSnapshotStart && sawSnapshotEnd,
    binaryChannelCloseOk: sawEnd,
    firstFrameMs: firstTextAt ? +(firstTextAt - subAt).toFixed(1) : null,
    firstOutputMs: firstBinaryOutputAt ? +(firstBinaryOutputAt - subAt).toFixed(1) : null,
    echoRoundTripMs: sawEcho ? +(sawEcho - sentAt).toFixed(1) : null
  }
}

async function spawnOrcad(bin: string, dir: string): Promise<{ proc: ChildProcess; ready: any }> {
  const proc = spawn(bin, ['serve', '--data-dir', dir, '--port', '0', '--json'], {
    env: { ...process.env, ORCA_BACKGROUND_LAUNCH: '1' },
    stdio: ['ignore', 'pipe', 'pipe']
  })
  const ready = await new Promise<any>((resolve, reject) => {
    let buf = ''
    let errBuf = ''
    proc.stdout!.on('data', (d) => {
      buf += d.toString()
      const nl = buf.indexOf('\n')
      if (nl >= 0) {
        try {
          resolve(JSON.parse(buf.slice(0, nl)))
        } catch (e) {
          reject(e)
        }
      }
    })
    proc.stderr!.on('data', (d) => (errBuf += d.toString()))
    proc.once('exit', (code) => reject(new Error(`orcad exited (${code}): ${errBuf}`)))
  })
  return { proc, ready }
}

async function stopOrcad(proc: ChildProcess) {
  if (proc.exitCode !== null) return
  proc.kill('SIGTERM')
  await new Promise<void>((resolve) => {
    const t = setTimeout(() => {
      proc.kill('SIGKILL')
      resolve()
    }, 5000)
    proc.once('exit', () => {
      clearTimeout(t)
      resolve()
    })
  })
}

async function runRestartSuite(bin: string, dir: string) {
  let proc: ChildProcess | null = null
  try {
    // 1. Start, connect with ticket, verify 0600 and no plaintext token on disk.
    let s = await spawnOrcad(bin, dir)
    proc = s.proc
    const offer1 = parseOffer(s.ready.pairing.url)
    const c1 = await connect(offer1.endpoint, offer1.publicKeyB64, {
      kind: 'token',
      deviceToken: offer1.deviceToken
    })
    const status = await c1.call('status.get')
    const caps: string[] = status.result.capabilities
    if (!caps.includes(RUNTIME_BINARY_CHANNELS_CAPABILITY) || !caps.includes('pairing.device-key.v1')) {
      throw new Error(`missing expected capabilities: ${JSON.stringify(caps)}`)
    }
    const registryPath = join(dir, 'orca-devices.json')
    const mode = statSync(registryPath).mode & 0o777
    if (mode !== 0o600) throw new Error(`expected orca-devices.json mode 0600, got ${mode.toString(8)}`)
    const rawRegistry = readFileSync(registryPath, 'utf8')
    if (rawRegistry.includes(offer1.deviceToken)) {
      throw new Error('plaintext pairing token leaked into orca-devices.json')
    }
    c1.close()
    await stopOrcad(proc)

    // 2. Restart: pending pairing survives restart. Exchange ticket across restart.
    s = await spawnOrcad(bin, dir)
    proc = s.proc
    const c2 = await connect(s.ready.boundEndpoint, offer1.publicKeyB64, {
      kind: 'token',
      deviceToken: offer1.deviceToken
    })
    const newToken = randomBytes(24).toString('hex')
    const ex = await c2.call('pairing.exchangeTicket', { deviceToken: newToken })
    if (!ex.ok) throw new Error(`exchangeTicket failed after restart: ${JSON.stringify(ex)}`)
    c2.close()
    await stopOrcad(proc)

    // 3. Restart: pending exchange survives restart. First sign-in promotes it & retires ticket.
    s = await spawnOrcad(bin, dir)
    proc = s.proc
    const c3 = await connect(s.ready.boundEndpoint, offer1.publicKeyB64, {
      kind: 'token',
      deviceToken: newToken
    })
    if (!(await c3.call('status.get')).ok) throw new Error('status.get failed on exchanged token')
    let oldOk = true
    try {
      const stale = await connect(s.ready.boundEndpoint, offer1.publicKeyB64, {
        kind: 'token',
        deviceToken: offer1.deviceToken
      })
      stale.close()
    } catch {
      oldOk = false
    }
    if (oldOk) throw new Error('old pairing token was not retired after restart + exchange')

    // 4. Register Ed25519 device key, restart, authenticate with device key only, run binary terminal test.
    const dk = makeDeviceKey()
    const reg = await c3.call('pairing.registerDeviceKey', {
      devicePublicKeyB64: dk.publicKeyB64,
      deviceProofB64: dk.signProof('register', c3.transcriptHashB64()),
      deviceLabel: 'E2E Phone'
    })
    if (!reg.ok) throw new Error(`registerDeviceKey failed: ${JSON.stringify(reg)}`)
    const keyDeviceId: string = reg.result.deviceId
    c3.close()
    await stopOrcad(proc)

    s = await spawnOrcad(bin, dir)
    proc = s.proc
    const c4 = await connect(s.ready.boundEndpoint, offer1.publicKeyB64, {
      kind: 'device-key',
      deviceId: keyDeviceId,
      signProof: (t) => dk.signProof('auth', t)
    })
    const binStats = await runBinaryTerminalCheck(c4, 1)
    c4.close()

    // 5. Fresh ticket forked to a device key: key sign-in retires the ticket's pairing token.
    const offerFresh = parseOffer(s.ready.pairing.url)
    const c5 = await connect(offerFresh.endpoint, offerFresh.publicKeyB64, {
      kind: 'token',
      deviceToken: offerFresh.deviceToken
    })
    const dk2 = makeDeviceKey()
    const reg2 = await c5.call('pairing.registerDeviceKey', {
      devicePublicKeyB64: dk2.publicKeyB64,
      deviceProofB64: dk2.signProof('register', c5.transcriptHashB64()),
      deviceLabel: 'E2E Phone 2'
    })
    if (!reg2.ok) throw new Error(`registerDeviceKey (fork) failed: ${JSON.stringify(reg2)}`)
    c5.close()
    const c6 = await connect(offerFresh.endpoint, offerFresh.publicKeyB64, {
      kind: 'device-key',
      deviceId: reg2.result.deviceId,
      signProof: (t) => dk2.signProof('auth', t)
    })
    c6.close()
    let freshTicketStillWorks = true
    try {
      const stale = await connect(offerFresh.endpoint, offerFresh.publicKeyB64, {
        kind: 'token',
        deviceToken: offerFresh.deviceToken
      })
      stale.close()
    } catch {
      freshTicketStillWorks = false
    }
    if (freshTicketStillWorks) throw new Error('forked ticket token was not retired on key sign-in')

    console.log(
      JSON.stringify({
        cipher: cipherArg,
        capabilities: caps,
        registryMode: mode.toString(8),
        pendingPairingSurvivedRestart: true,
        exchangeSurvivedRestart: true,
        pairingTokenRetired: true,
        deviceKeySurvivedRestart: true,
        forkedTicketRetiredOnKeySignIn: true,
        ...binStats
      })
    )
  } finally {
    if (proc) await stopOrcad(proc)
  }
}

if (orcadBin && dataDir) {
  await runRestartSuite(orcadBin, dataDir)
  process.exit(0)
}

const url = args[0]
const offer = parseOffer(url)
const out: Record<string, unknown> = { cipher: cipherArg }
const t0 = performance.now()
const c = await connect(offer.endpoint, offer.publicKeyB64, {
  kind: 'token',
  deviceToken: offer.deviceToken
})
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
Object.assign(out, await runBinaryTerminalCheck(c, 1))
const dk = makeDeviceKey()
const reg = await c.call('pairing.registerDeviceKey', {
  devicePublicKeyB64: dk.publicKeyB64,
  deviceProofB64: dk.signProof('register', c.transcriptHashB64()),
  deviceLabel: 'E2E Phone'
})
out.deviceKeyRegistered = reg.ok
const cKey = await connect(offer.endpoint, offer.publicKeyB64, {
  kind: 'device-key',
  deviceId: reg.result.deviceId,
  signProof: (t) => dk.signProof('auth', t)
})
out.deviceKeyAuth = (await cKey.call('status.get')).ok
cKey.close()
const c2 = await connect(offer.endpoint, offer.publicKeyB64, { kind: 'token', deviceToken: newToken })
out.reconnectWithExchangedToken = (await c2.call('status.get')).ok
c2.close()
let oldOk = true
try {
  const c3 = await connect(offer.endpoint, offer.publicKeyB64, {
    kind: 'token',
    deviceToken: offer.deviceToken
  })
  c3.close()
} catch {
  oldOk = false
}
out.pairingTokenRetired = !oldOk
if (holdMs) {
  out.held = true
  console.log(JSON.stringify(out))
  await new Promise((r) => setTimeout(r, holdMs))
} else {
  console.log(JSON.stringify(out))
}
c.close()
process.exit(0)
