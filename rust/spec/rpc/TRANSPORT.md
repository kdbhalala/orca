# Orca RPC transport and handshake (as implemented in TypeScript)

Every fact cites `file:line` in the TS tree at this commit. The Rust `orca-rpc` crate (T16) must match
these bytes. Where TS differs from the plan's wording, this document records what TS does.

Paths below are relative to `src/main/runtime/rpc/` unless they start with `src/`.

## 0. Discrepancies against the task brief

| Brief says | TS does |
| --- | --- |
| Peer-UID auth on the Unix socket | **No peer-UID check exists.** Access control is socket mode `0600` (`transports/unix-socket-transport.ts:69`), a private relocated socket dir owned by the uid (`src/main/daemon/endpoint/publication/daemon-socket-endpoint-path.ts:34-46`), and a bearer token in a mode `0600` metadata file (`server/runtime-rpc-request-admission.ts:172-175`, `src/shared/secure-storage/secure-file.ts:183-185`). `grep SO_PEERCRED\|getpeereid` finds only an unrelated WSL file. Rust may add peer-UID as defence in depth, but it is not wire-visible. |
| Protocol version numbers | One version triple: `RUNTIME_PROTOCOL_VERSION = 3`, min client 2, min server 2 (`src/shared/remote-runtime/protocol/protocol-version.ts:56-58`). It is not sent in the request envelope. Clients learn it from `status.get` (see `methods.json`) and gate features by capability strings (`RUNTIME_CAPABILITIES`, same file `:78-111`). E2EE framing has its own version, `v: 2` (section 4). Pairing offer version is `2` (`src/shared/remote-runtime/pairing/mobile-relay-pairing-offer.ts:11`). |
| Caller identity values `desktop`, `cli`, `agent`, `mobile`, `bot-share` | Wire identity is `RpcCallerIdentity` = `local-cli` \| `desktop` \| `paired-device{deviceId, agent?}` (`callers/rpc-caller-identity.ts:7-14`). Permission scope is `RpcCallerScope` = `owner` \| `mobile` \| `runtime-paired` \| `bot-share` (`callers/rpc-caller-scope.ts:11-23`). `methods.json` maps both onto the five names. |

## 1. Endpoint metadata file

* File: `<userData>/orca-runtime.json` (`src/shared/remote-runtime/bootstrap/runtime-bootstrap.ts:42-46`).
* Shape (`runtime-bootstrap.ts:3-23`):
  `{ runtimeId: string, pid: number, transports: [{kind:'unix'|'named-pipe'|'websocket', endpoint:string}], authToken: string|null, startedAt: number }`.
  Older files carry a singular `transport`; readers accept both (`runtime-bootstrap.ts:26-40`).
* Written with `writeSecureJsonFile`: tmp file mode `0600`, chmod `0600`, atomic `rename`, dir `0700`
  (`src/shared/secure-storage/secure-file.ts:140-185`, `server/runtime-metadata.ts:10-15`).
* Written once all transports are bound, after the Unix transport and the optional WebSocket
  (`server/runtime-rpc-lifecycle.ts:166`). If the write fails, transports are
  closed and start fails. The file is republished if a dead runtime's metadata overwrote it
  (`server/runtime-rpc-request-admission.ts:183-219`, watcher `server/runtime-metadata-ownership-watch.ts`).
* Cleanup is owner-checked by pid and `runtimeId` (`server/runtime-metadata.ts:47-63`). Shared userData
  may describe another live runtime, so stop does not erase it (`server/runtime-rpc.ts:126`).
* `authToken` is `randomBytes(24).toString('hex')`, fresh per process start (`server/runtime-rpc-state.ts:87`).
* Other files in userData the runtime owns: `orca-devices.json` (`server/pairing/mobile-pairing-files.ts:3`),
  `orca-e2ee-keypair.json` (`src/shared/remote-runtime/host-store/runtime-e2ee-keypair-file.ts:5`,
  `{v:1, publicKeyB64, secretKeyB64}`, max 8 KiB, `server/pairing/e2ee-keypair.ts:15-86`), a WS fallback-port
  file (`transports/websocket/ws-fallback-port-store.ts`).

## 2. Unix socket and Windows named pipe (local CLI and desktop bridge)

### Endpoint names
* Unix: `<userData>/o-<pid>-<suffix>.sock`, suffix = `runtimeId` stripped to `[A-Za-z0-9_-]`, first 4 chars, else `rt`
  (`server/runtime-rpc-socket-metadata.ts:58-76`). If the path is too long for `sun_path`, it moves to
  `/tmp/.orca-daemon-<uid>/<sha256(userData)[0:12]>/<name>` (`daemon-socket-endpoint-path.ts:10-31`). That dir and its
  parent must be owned by the uid with no group/other bits, or start refuses (`daemon-socket-endpoint-path.ts:34-59`).
* Windows: `\\.\pipe\orca-<pid>-<suffix>` (`server/runtime-rpc-socket-metadata.ts:65-70`). No chmod; the per-process suffix is the only
  obscurity.
* Startup sweep: socket files matching `^o-(\d+)-[A-Za-z0-9_-]+\.sock$` whose pid is dead (`kill(pid,0)` gives ESRCH) are
  removed, in userData and the relocated dir. Own pid and EPERM pids are kept (`socket-metadata.ts:10,22-56`;
  call site `server/runtime-rpc-lifecycle.ts:75`). On bind, an existing file at the path is removed first
  (`transports/unix-socket-transport.ts:51-53`); socket is `chmod 0600` after listen (`:68-70`) and removed on stop (`:95-97`).

### Framing
* NDJSON: one JSON object per `\n`-terminated line, UTF-8, both directions (`unix-socket-transport.ts:129-157`, replies `:199`). Lines are trimmed; empty lines ignored (`:150-152`).
* Max inbound retained bytes per connection: `1 MiB` (`src/shared/remote-runtime/rpc/local-runtime-rpc-limits.ts:1`, check `unix-socket-transport.ts:137`). On overflow the server writes an error reply with code `request_too_large`, id `"unknown"`, then ends the socket (`:137-143`, `server/runtime-rpc-request-admission.ts:29-31`).
* Max connections: `32 + AGENT_WAIT_LONG_POLL_CAP(16) = 48` (`unix-socket-transport.ts:12`, `server/runtime-rpc-long-poll.ts:10`).
* Idle timeout: 30 s with no bytes; suspended while any request on the socket is in flight (`unix-socket-transport.ts:8,108-118`). TCP no-delay set (`:115`).
* Keepalive: for opted-in long polls only, the server writes `{"_keepalive":true}\n` every 10 s (`unix-socket-transport.ts:13,203-218`; interval `server/runtime-rpc-long-poll.ts:5`). Clients must skip such frames and refresh their timeout (`src/cli/runtime/connection/transport.ts:14-19` in the 160-215 excerpt, `_keepalive` check at `:34`).
* One request gets exactly one response on this transport. A streaming method returns `method_not_supported` ("requires a streaming transport") (`dispatch/rpc-request-admission-prologue.ts:108-117`).
* Long-poll classes (`ask`, `browser-host`, `wait`, `agent-wait`) are capacity limited; overflow returns `runtime_busy` (`server/runtime-rpc-request-admission.ts:40-48,77-127`, classes `server/runtime-rpc-long-poll.ts:5-60`).

### Request envelope (`RpcRequest`, `core.ts:77-100`)
```
{ "id": "<non-empty string>", "authToken": "<runtime token>", "method": "<name>", "params": <any>,
  "orchestrationContractVersion"?, "orchestrationRequestId"?, "orchestrationPeerRun"?,
  "compatibilityInvocationId"?, "orchestrationCompatibilityEvidence"?, "expectedRuntimeSource"?,
  "executionHost"?, "binaryChannel"?, "binaryChannelCapabilities"? }
```
### Response envelope (`core.ts:60-82`)
```
{ "id", "ok": true,  "result": <any>, "streaming"?: true, "_meta": { "runtimeId": "<id>" } }
{ "id", "ok": false, "error": { "code": "<string>", "message": "<string>", "data"?: <any> }, "_meta": { "runtimeId" } }
```
(`responses/rpc-response.ts:63-85`). `data` is omitted, not null, when absent.

### Auth and caller identity (Unix/pipe)
1. Reject non-JSON: code `bad_request`, id `unknown` (`server/runtime-rpc-request-admission.ts:156-161`).
2. Missing/empty `id` -> `bad_request` "Missing request id" (`:163-165`); missing `method` -> `bad_request` (`:166-168`).
3. Missing `authToken` -> `unauthorized` "Missing auth token" (`:169-171`). Mismatch -> `unauthorized` "Invalid auth token" (`:175`).
   Comparison is a plain `===` (`:172`); the Rust port should use a constant-time compare (no wire effect).
4. Match -> scope `owner` (`callers/rpc-caller-scope.ts:` `OWNER_RPC_CALLER_SCOPE`), identity stamped `local-cli` (`server/runtime-rpc-request-admission.ts:59`).
   The desktop's in-process IPC stamps `desktop` instead (`callers/rpc-caller-identity.ts:18-21`).
5. `pairing.*` admin context is attached only for owner scope (`:61-63`).
6. While `idleStopFenced` or an update candidate is fenced, every request is refused undispatched (`:25-27`).

### Dispatch order after auth (`dispatcher.ts`, `dispatch/rpc-request-admission-prologue.ts`)
`method_not_found` ("Unknown method: X", `dispatch/rpc-request-admission-prologue.ts:79`), then caller denial `forbidden` (`:75`), then params parse -> `invalid_argument`,
then transport check -> `method_not_supported`, then bot-share checks (`not_found`/`forbidden`), then the orcad readiness wait
(`startup/orcad-readiness.ts:22`, 10 s) before the handler (`dispatcher.ts:84-90`). Handler errors map via `responses/rpc-response.ts:189-300`
(`runtime_error` by default; passthrough codes keep their own code; Zod errors -> `invalid_argument`).

## 3. WebSocket transport (paired mobile, remote desktop, web client)

* Endpoint string advertised in metadata and QR: `ws://<host>:<port>`, IPv6 hosts bracketed (`server/runtime-rpc-pairing-types.ts:31`).
* Bind host: loopback by default; all interfaces after a connected `network`-reach device or explicit serve flag (`server/runtime-rpc-lifecycle.ts` `resolveInitialWebSocketBindHost`).
* Port: configured port, then persisted fallback, then a deterministic ladder, then port 0 (`transports/websocket/ws-transport.ts:174-223`). A strict pin refuses to move (`:178-185`, error code `pinned_port_unavailable` `:321-332`).
* Plain HTTP server with `ws` upgrade (`ws-transport.ts:229-262`). Without a static web client plain HTTP gets a 404 (`:228-231`). Optional static web client served from the same port (`static-web-client-handler.ts`).
* Limits: max WS connections 128 (`ws-transport.ts:35`), max TCP 256 (`:37`), `maxPayload` = 1 MiB (`:27`, `remote-runtime-memory-limits.ts:10`). Over capacity: `rejectNodeWebSocketOverCapacity` (`node-websocket-lifecycle.ts`).
* Pre-auth deadline: 10 s to a bound client id, else `terminate()` (`ws-transport.ts:39`, `node-websocket-lifecycle.ts:77-83`). E2EE handshake deadline is also 10 s (`src/shared/remote-runtime/e2ee/paired-e2ee-handshake-deadline.ts:6`), close `4002 "E2EE handshake timeout"` (`mobile/e2ee/e2ee-channel.ts:109-111`).
* Heartbeat: protocol ping every 15 s, 3 missed probes reaps the socket (`ws-transport.ts:42`, `remote-runtime-server-heartbeat.ts:5`). Every inbound frame counts as life (`node-websocket-lifecycle.ts:36-38`).
* Source admission: per-source unauthenticated cap and network-source guard decide at TCP accept (`ws-transport.ts:243-253`, `source-admission/`).
* Auth is **not** the runtime token. Each request carries `deviceToken` (or none, once E2EE binds identity). The server rechecks the device on every request so a revoke refuses immediately (`server/runtime-rpc-websocket-dispatch.ts:128-199`). Mismatch codes: `unauthorized` "Device token mismatch" / "Missing device token" / "Invalid device token" (`:137,193,201`).
* Replies may be streaming: multiple responses per request id, each `ok:true`, with `streaming:true` until the last (`dispatcher.ts:104-170`, `core.ts:60-66`).
* Mobile requests are admitted only for methods in `MOBILE_RPC_METHOD_ALLOWLIST` (640 methods; `server/runtime-rpc-mobile-method-allowlist.ts:4`, routing table `server/runtime-rpc-mobile-method-routing.ts`). Others: `forbidden` (`callers/rpc-caller-scope.ts:54-63`).
* `executionHost` on a request routes it to a paired server or SSH host; unknown targets return `invalid_argument` "Invalid executionHost" or `remote_runtime_unavailable` (`server/runtime-rpc-websocket-dispatch.ts:31-99`).
* Oversize replies: a reply that cannot be sealed within 4 MiB returns error code `reply_too_large` (`src/shared/remote-runtime/rpc/runtime-rpc-staged-reply.ts:11`) for that request instead of closing the socket (`server/runtime-rpc-reply-size-limit.ts:12-41`; limit `remote-runtime-memory-limits.ts:8`). A client may fetch large replies in parts through `rpc.callInParts` (`server/runtime-rpc-staged-replies.ts`).
* Close codes: `4001` unauthorized/invalid handshake or auth, `4002` handshake timeout, `4003` decrypt failures (5 in a row, or one before auth in v2), `4410` clean orcad idle stop, `1012` stopping with requests in flight, `1013` outbound buffer overflow, `1009` frame too large (`mobile/e2ee/e2ee-channel.ts:36,110,125,185-188,211,319`, `server/runtime-rpc.ts:78-86`, `remote-runtime-memory-limits.ts:9`).

## 4. Mobile E2EE over WebSocket (direct or relay)

Application-layer encryption runs on top of the socket. The host key is the Curve25519 key from `orca-e2ee-keypair.json`; phones pin it from the pairing offer.

### State machine (`mobile/e2ee/e2ee-channel.ts:59,122-175`)
`awaiting_hello` -> `awaiting_auth` -> `ready`. A relay may supply a pre-completed v2 hello/ready (`initialV2Session`, `:48-49,104-107`).

### v2 handshake (current; `e2ee-channel.ts:204-220`)
1. Client text frame (plain JSON), exact key set (`src/shared/remote-runtime/e2ee/mobile-e2ee-v2-contract.ts:16-27,58-75`):
   `{type:"e2ee_hello", v:2, clientPublicKeyB64, clientNonceB64, capabilities:{framing:[2], payloadKinds:["text","binary"], ciphers?:["xsalsa20-poly1305"|"aes-256-gcm", ...]}, context:{protocol:"orca-mobile-e2ee", initiator:"mobile", responder:"desktop", transport:"direct"|"relay", relayHostId?}}`.
   Public key and nonces: canonical base64 of exactly 32 bytes (`:252-267`). `relayHostId` (relay only): 16 chars `[A-Za-z0-9_-]` (`:52,181-186`).
2. Host replies plain JSON (`mobile/e2ee/mobile-e2ee-v2-desktop-session.ts:71-83`):
   `{type:"e2ee_ready", v:2, desktopPublicKeyB64, clientNonceB64:<echo>, desktopNonceB64:<32 random bytes>, selection:{framing:2, payloadKinds:["text","binary"], cipher?}, context:<echo>}`.
   Cipher: if `ciphers` offered, host picks `aes-256-gcm` when offered else `xsalsa20-poly1305`; if none offered, no `cipher` field and secretbox is used (`:63-70,101`). Context must equal the host's expected transport context (`e2ee-channel.ts:205-209`).
3. Shared secret = `nacl.box.before(clientPublicKey, hostSecretKey)` (X25519+HSalsa20) (`:88`, `src/shared/remote-runtime/e2ee/node/e2ee-crypto.ts:13-15`).
4. Transcript (`mobile-e2ee-v2-contract.ts:110-159`): concatenation of fields, each as `u32be(len(name)) name u32be(len(value)) value`, in this order:
   `domain="orca-mobile-e2ee/v2/transcript"`, mobile-to-desktop `type`, `version`(u32be), `client-public-key`, `client-nonce`, `capabilities.framing`(u32be count + u32be items), `capabilities.payload-kinds`(u32be count + (u32be len + utf8) items), `capabilities.ciphers` (only if offered), mobile-to-desktop context `protocol,initiator,responder,transport,relay-host-id` (empty string if absent), desktop-to-mobile `type`, `version`, `desktop-public-key`, `client-nonce-echo`, `desktop-nonce`, `selection.framing`(u32be), `selection.payload-kinds`, `selection.cipher` (only if selected), desktop-to-mobile context fields.
5. Keys (`src/shared/remote-runtime/e2ee/paired-e2ee-v2-key-schedule.ts:6-29`): `th = SHA256(transcript)`, `salt = SHA256("orca-mobile-e2ee/v2/salt\0" || clientNonce || desktopNonce)`, `info = "orca-mobile-e2ee/v2/session\0" || th`, `okm = HKDF-SHA256(sharedSecret, salt, info, 96)`; mobileToDesktopKey = okm[0..32], desktopToMobileKey = okm[32..64], sessionId = okm[64..96].

### v2 frame sealing (`src/shared/remote-runtime/e2ee/mobile-e2ee-v2-framing.ts`)
* Header (42 bytes) = `sessionId(32) || direction(1; 0=mobile-to-desktop, 1=desktop-to-mobile) || payloadKind(1; 0=text, 1=binary) || counter(u64 big-endian)` (`:36,122-146,181-187,201-207`).
* One counter per direction, starting at 0, +1 per accepted frame; no payload-kind split of the counter (host: `mobile-e2ee-v2-desktop-session.ts:39-40,127-140`). Frames must arrive in counter order; a failed open does not advance it.
* Cipher `xsalsa20-poly1305` (`:52-70,101-119`): nonce(24) = `sessionId[0..12] || 0x02 || direction || payloadKind || 0x00 || counter(u64be)` (`:148-163`). Plaintext = header || payload; output = `nonce || secretbox(plaintext)` (MAC 16 bytes first, as tweetnacl). Receiver checks the nonce bytes equal the expected nonce and the decrypted header equals the expected header.
* Cipher `aes-256-gcm` (`:52-60,91-99`): IV(12) = `sessionId[0] sessionId[1] 0x02 ((direction<<1)|payloadKind) counter(u64be)` (`:165-179`); AAD = the 42-byte header; output = `iv(12) || tag(16) || ciphertext` (`:16-17`).
* Text frames travel as WebSocket text containing canonical base64 of the sealed bytes; binary frames as WebSocket binary containing the sealed bytes (`mobile-e2ee-v2-desktop-session.ts:105-125`). Inbound base64 limit `ceil((4 MiB + 82)/3)*4` chars (`:28-31`); v2 frame overhead is 82 bytes (`remote-runtime-memory-limits.ts:33`).
* Outbound caps: JSON 4 MiB, binary frame 8 MiB, binary payload 8 MiB - 82 (`remote-runtime-memory-limits.ts:8,32-35`).
* Compressed frames (capability `transport.compressed-frames.v1`): a *binary* payload `0x7a, kindByte(1=text,2=binary), u32le inflatedLen, gzip member`, sealed as a normal binary frame; used for payloads >= 1024 bytes (`paired-e2ee-compressed-frame.ts:11-76`). Disable via env `ORCA_DISABLE_MOBILE_COMPRESSED_FRAMES=1` (`:14-18`).

### Auth frame (first sealed text frame from the client; `mobile/e2ee/mobile-e2ee-auth-validation.ts:49-121`)
* v2 token auth: `{type:"e2ee_auth", v:2, transcriptHashB64:<base64 th>, deviceToken, clientCapabilities?, teammateView?}`. Exact key set; `clientCapabilities` is allowed on direct sockets (and on relay for `runtime` scope only) (`:30,87-101`, `:171-178`). Token length 1..512 (`:38`).
* v2 device-key auth: `{type:"e2ee_auth", v:2, transcriptHashB64, deviceId(<=128), deviceProofB64, clientCapabilities?, teammateView?}`; `deviceProofB64` = base64 of a 64-byte `nacl.sign.detached` (Ed25519) signature over `"orca-device-proof/v1\0" + purpose + "\0" + transcriptHash` with purpose `auth` (`src/shared/remote-runtime/pairing/device-key-proof.ts:5-25,50-52`, `mobile-e2ee-auth-validation.ts:104-120`).
* Host success reply (sealed text): `{type:"e2ee_authenticated", v:2, transcriptHashB64}` (`e2ee-channel.ts:272-276`).
* Failure: sealed error then close `4001` (`:255-259`). Failure codes: `bad_auth`, `unauthorized`, `device_revoked`, `registry_unavailable`, `bad_proof` (`mobile-e2ee-auth-validation.ts:123-128`).
* After `ready`, every sealed text frame is a plain RPC request JSON using the WebSocket envelope above (`deviceToken` optional) (`e2ee-channel.ts:288-300`).

### Legacy (v1) framing (still accepted unless `requireV2`; `e2ee-channel.ts:222-245,135-175`)
* Hello `{type:"e2ee_hello", publicKeyB64}`; host replies plain `{type:"e2ee_ready"}`. Key = `nacl.box.before`. Each frame = base64(`nonce(24) || nacl.box.after(plaintext)`) for text, raw `nonce||box` for binary (`e2ee-crypto.ts:32-74`). Text cap 4 MiB plaintext (`:4-7`). Auth frame `{type:"e2ee_auth", deviceToken, clientCapabilities?}` with no `v`, `transcriptHashB64` or key fields (`mobile-e2ee-auth-validation.ts:68-82`); reply `{type:"e2ee_authenticated"}`. Five consecutive decrypt failures close `4003`.
* A client with a latched v2 host never falls back to legacy (`paired-e2ee-framing-policy.ts:19-39`).

### Relay (cloud) data sockets
* Host dials the relay cell and opens one WebSocket per paired connection; max message 1 MiB, no per-message deflate (`transports/relay-transport.ts:21,32-38`). Connection open record: `{connId, connTicket, kind:'invite'|'resume', relayDeviceId, attachDeadlineMs, e2eeHello?}` (`:40-47`). E2EE hello can arrive early in upgrade headers, creating a pre-completed v2 session (`transports/relay-data-socket-opener.ts`, `mobile/mobile-e2ee-early-session.ts`).
* Relay offer fields in the pairing offer: `v:1, directorUrl, cellUrl` (canonical https origins), `assignmentEpoch`, `relayHostId` (16 b64url), `inviteToken` (43 b64url), `inviteExpiresAt` (future, <= 10 min + 30 s skew), `e2eeFraming:2` (`mobile-relay-pairing-offer.ts:13-17,47-74`). `cloud/` is unchanged by the port; the relay contract lives in `cloud/packages/relay-contract`.

## 5. Pairing offers and device registry

* Offer URL: `orca://pair?code=<base64url(JSON)>` (no padding), max code 128 KiB (`src/shared/remote-runtime/pairing/pairing.ts:8-20`, `mobile-pairing-protocol-limits.ts:1`). Parser also accepts a fragment, or a bare base64 code (`pairing.ts:33-71`).
* Offer JSON (`mobile-relay-pairing-offer.ts:76-88`): `{v:2, endpoint:string(<=16 KiB), deviceToken(<=64 KiB), publicKeyB64(<=4 KiB), pairedDeviceId?(<=128), scope?:'mobile'|'runtime', relay?:{...}, hostDescriptor?}`. `relay` and `scope:'runtime'` cannot combine (`:90`).
* Host-minted device token: 24 random bytes hex = 48 chars; device id = UUID (`server/pairing/device-credential.ts:10`). Exchange tokens: 48-128 lowercase hex (`src/shared/remote-runtime/pairing/ticket-exchange-contract.ts:5`).
* Ticket exchange RPC: params `{deviceToken}` strict; result `{deviceId}` (`ticket-exchange-contract.ts:11-24`, `server/pairing/pairing-ticket-exchange.ts`).
* `orca-devices.json` rows (`server/pairing/device-entry.ts:20-80`): `deviceId, name, tokenHash (sha256 hex; legacy plaintext `token` read but never written back), scope ('mobile'|'runtime'), pairedAt, lastSeenAt, relayBinding?, grants?, credentialRevision?, credentialKind?:'device-key', devicePublicKeyB64?, parentDeviceId?, offerExpiresAt?, ticket?, exchangeTokenHash?, pushRegistration?, ...`. Token hash: `SHA-256(token)` hex (`server/pairing/device-token-hash.ts:9`). Writes merge over the on-disk file and quarantine unreadable files rather than overwrite (`device-registry-store.ts:17-30`, `device-registry-disk-merge.ts`).
* Revocation closes the device's sockets with `ws.terminate()` (`ws-transport.ts:148-157`) and is rechecked on every request.
* Share (teammate) devices live in `bot-share-devices.json` (`server/pairing/mobile-pairing-files.ts:5`) and use `botShare` auth; their calls are limited by each method's `share` rule (see `methods.json` field `share`).

## 6. Binary channels and stream frames

All binary frames travel through the E2EE binary channel on WebSocket (the Unix socket has no binary transport: `core.ts:` `sendBinary` "absent on Unix and non-E2EE WebSocket paths").

* Channel frame (capability `rpc.binary-channels.v1`; `src/shared/remote-runtime/protocol/runtime-binary-channel.ts:15-72`): 8-byte header `0x6d, version=1, opcode(1=Data,2=Close), 0x00, channel u32le` then payload. Channel numbers 1..2^32-1; max 256 open per connection (`:35`); max payload client->host = 1 MiB - 128 - 8, host->client = 8 MiB - 82 - 8 (`:28-33`). A request opens or joins a channel by sending `"binaryChannel": <n>` (and optionally `"binaryChannelCapabilities"`) in the request (`core.ts:97-99`, `runtime-binary-channel.ts:18`). Host: `server/runtime-binary-channels.ts:36-80`.
* Terminal stream frame (`src/shared/terminal/stream/terminal-stream-protocol.ts:3-39,72-107`): 16-byte header `0x74, version=1, opcode, 0x00, streamId u32le, seq as two u32le (high word at 8, low at 12)` then payload. Opcodes: Output 1, SnapshotStart 2, SnapshotChunk 3, SnapshotEnd 4, Resized 5, Error 6, Input 7, Resize 8, Subscribe 9, Unsubscribe 10, SnapshotRequest 11, Metadata 12, Ack 13, ClaimViewport 14, OutputSpan 15, SetOutputPaused 16, WriteUnavailable 17, InputAck 18, PausedOutputDropped 19, SetOutputCadence 20. InputAck payload empty = applied, `[1]` = delivery-unknown, `[2]` = resend (`:42-63`). JSON payloads max 8 MiB, 256k structural tokens, depth 32 (`:6-10`).
* Other leading bytes already taken: `0x7a` compressed, `0x62` screencast, `0x64` download copy (`runtime-binary-channel.ts:20-21`).

## 7. Capabilities and versions to emulate

* `status.get` reports protocol version and capability list; Rust must advertise exactly the capabilities it implements. The full TS list is built in `protocol-version.ts:78-111`; clients feature-gate on those strings, so omitting a capability is safe, advertising an unimplemented one is not.
* Client capabilities arrive in the auth frame (`clientCapabilities`) and via `runtime.clientCapabilities.update` (`server/runtime-rpc-websocket-dispatch.ts:251-256`).
* Device `scope` values: `mobile`, `runtime` (`server/pairing/device-entry.ts`, `DeviceScope`). Runtime-paired clients hold standard permissions plus optional `desktop-control` grant, never `pairing-admin` (`callers/rpc-caller-scope.ts:44-52`, `callers/rpc-method-permission.ts`).
