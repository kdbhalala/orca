//! E2EE v2: handshake validation, transcript, HKDF key schedule, and counter-bound frames.
use aes_gcm::{
    Aes256Gcm, Key, Nonce as GcmNonce,
    aead::{AeadInPlace, KeyInit},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use crypto_secretbox::{
    XSalsa20Poly1305,
    aead::{AeadInPlace as SbAead, KeyInit as SbKeyInit},
};
use hkdf::Hkdf;
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

const PROTOCOL: &str = "orca-mobile-e2ee";
const TRANSCRIPT_DOMAIN: &str = "orca-mobile-e2ee/v2/transcript";
const SALT_LABEL: &[u8] = b"orca-mobile-e2ee/v2/salt\0";
const INFO_LABEL: &[u8] = b"orca-mobile-e2ee/v2/session\0";
const NONCE_LEN: usize = 24;
const IV_LEN: usize = 12;
const TAG_LEN: usize = 16;
const HEADER_LEN: usize = 42;
const FRAME_VERSION: u8 = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cipher {
    Xsalsa20Poly1305,
    Aes256Gcm,
}

impl Cipher {
    fn name(self) -> &'static str {
        match self {
            Cipher::Xsalsa20Poly1305 => "xsalsa20-poly1305",
            Cipher::Aes256Gcm => "aes-256-gcm",
        }
    }
    fn parse(v: &Value) -> Option<Self> {
        match v.as_str()? {
            "xsalsa20-poly1305" => Some(Cipher::Xsalsa20Poly1305),
            "aes-256-gcm" => Some(Cipher::Aes256Gcm),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    MobileToDesktop,
    DesktopToMobile,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PayloadKind {
    Text,
    Binary,
}

fn direction_byte(d: Direction) -> u8 {
    (d == Direction::DesktopToMobile) as u8
}
fn kind_byte(k: PayloadKind) -> u8 {
    (k == PayloadKind::Binary) as u8
}

pub struct Handshake {
    pub client_public_key: [u8; 32],
    pub desktop_public_key: [u8; 32],
    pub client_nonce: [u8; 32],
    pub desktop_nonce: [u8; 32],
    pub cipher: Option<Cipher>,
    transcript: Vec<u8>,
}

impl Handshake {
    pub fn transcript(&self) -> &[u8] {
        &self.transcript
    }
}

fn exact_keys(v: &Value, keys: &[&str]) -> bool {
    v.as_object()
        .is_some_and(|o| o.len() == keys.len() && keys.iter().all(|k| o.contains_key(*k)))
}

fn canonical_32(v: &Value) -> Option<[u8; 32]> {
    let s = v.as_str()?;
    if s.len() != 44 {
        return None;
    }
    STANDARD.decode(s).ok()?.try_into().ok()
}

fn is_text_binary(v: &Value) -> bool {
    v.as_array()
        .is_some_and(|a| a.len() == 2 && a[0] == "text" && a[1] == "binary")
}

/// Returns the context fields (relay host id empty for direct).
fn parse_context(v: &Value) -> Option<[String; 5]> {
    let transport = v.get("transport")?.as_str()?;
    let keys: &[&str] = match transport {
        "relay" => &[
            "protocol",
            "initiator",
            "responder",
            "transport",
            "relayHostId",
        ],
        "direct" => &["protocol", "initiator", "responder", "transport"],
        _ => return None,
    };
    if !exact_keys(v, keys)
        || v["protocol"] != PROTOCOL
        || v["initiator"] != "mobile"
        || v["responder"] != "desktop"
    {
        return None;
    }
    let host = if transport == "relay" {
        let h = v["relayHostId"].as_str()?;
        if h.len() != 16
            || !h
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return None;
        }
        h.to_string()
    } else {
        String::new()
    };
    Some([
        PROTOCOL.into(),
        "mobile".into(),
        "desktop".into(),
        transport.into(),
        host,
    ])
}

fn parse_ciphers(v: &Value) -> Option<Vec<Cipher>> {
    let a = v.as_array()?;
    if a.is_empty() || a.len() > 2 {
        return None;
    }
    let out: Option<Vec<Cipher>> = a.iter().map(Cipher::parse).collect();
    let out = out?;
    (out.len() == 1 || out[0] != out[1]).then_some(out)
}

fn field(out: &mut Vec<u8>, name: &str, value: &[u8]) {
    out.extend_from_slice(&(name.len() as u32).to_be_bytes());
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(&(value.len() as u32).to_be_bytes());
    out.extend_from_slice(value);
}

fn string_list(items: &[&str]) -> Vec<u8> {
    let mut out = (items.len() as u32).to_be_bytes().to_vec();
    for s in items {
        out.extend_from_slice(&(s.len() as u32).to_be_bytes());
        out.extend_from_slice(s.as_bytes());
    }
    out
}

fn context_fields(out: &mut Vec<u8>, prefix: &str, c: &[String; 5]) {
    for (suffix, value) in [
        ("protocol", &c[0]),
        ("initiator", &c[1]),
        ("responder", &c[2]),
        ("transport", &c[3]),
        ("relay-host-id", &c[4]),
    ] {
        field(out, &format!("{prefix}.context.{suffix}"), value.as_bytes());
    }
}

/// Validates hello/ready like `validateMobileE2EEV2Handshake`; `None` on any deviation.
pub fn validate_handshake(hello: &Value, ready: &Value) -> Option<Handshake> {
    if !exact_keys(
        hello,
        &[
            "type",
            "v",
            "clientPublicKeyB64",
            "clientNonceB64",
            "capabilities",
            "context",
        ],
    ) || !exact_keys(
        ready,
        &[
            "type",
            "v",
            "desktopPublicKeyB64",
            "clientNonceB64",
            "desktopNonceB64",
            "selection",
            "context",
        ],
    ) || hello["type"] != "e2ee_hello"
        || hello["v"] != 2
        || ready["type"] != "e2ee_ready"
        || ready["v"] != 2
        || ready["clientNonceB64"] != hello["clientNonceB64"]
    {
        return None;
    }
    let caps = &hello["capabilities"];
    let has_ciphers = caps.get("ciphers").is_some();
    let cap_keys: &[&str] = if has_ciphers {
        &["framing", "payloadKinds", "ciphers"]
    } else {
        &["framing", "payloadKinds"]
    };
    let framing_ok = caps["framing"]
        .as_array()
        .is_some_and(|a| a.len() == 1 && a[0] == 2);
    if !exact_keys(caps, cap_keys) || !framing_ok || !is_text_binary(&caps["payloadKinds"]) {
        return None;
    }
    let offered = if has_ciphers {
        Some(parse_ciphers(&caps["ciphers"])?)
    } else {
        None
    };
    let sel = &ready["selection"];
    let sel_keys: &[&str] = if has_ciphers {
        &["framing", "payloadKinds", "cipher"]
    } else {
        &["framing", "payloadKinds"]
    };
    if !exact_keys(sel, sel_keys) || sel["framing"] != 2 || !is_text_binary(&sel["payloadKinds"]) {
        return None;
    }
    let cipher = match &offered {
        Some(list) => {
            let c = Cipher::parse(&sel["cipher"])?;
            list.contains(&c).then_some(c)?;
            Some(c)
        }
        None => None,
    };
    let hello_ctx = parse_context(&hello["context"])?;
    if hello_ctx != parse_context(&ready["context"])? {
        return None;
    }
    let client_public_key = canonical_32(&hello["clientPublicKeyB64"])?;
    let desktop_public_key = canonical_32(&ready["desktopPublicKeyB64"])?;
    let client_nonce = canonical_32(&hello["clientNonceB64"])?;
    let desktop_nonce = canonical_32(&ready["desktopNonceB64"])?;

    let mut t = Vec::new();
    field(&mut t, "domain", TRANSCRIPT_DOMAIN.as_bytes());
    field(&mut t, "mobile-to-desktop.type", b"e2ee_hello");
    field(&mut t, "mobile-to-desktop.version", &2u32.to_be_bytes());
    field(
        &mut t,
        "mobile-to-desktop.client-public-key",
        &client_public_key,
    );
    field(&mut t, "mobile-to-desktop.client-nonce", &client_nonce);
    let mut framing = 1u32.to_be_bytes().to_vec();
    framing.extend_from_slice(&2u32.to_be_bytes());
    field(&mut t, "mobile-to-desktop.capabilities.framing", &framing);
    field(
        &mut t,
        "mobile-to-desktop.capabilities.payload-kinds",
        &string_list(&["text", "binary"]),
    );
    if let Some(list) = &offered {
        let names: Vec<&str> = list.iter().map(|c| c.name()).collect();
        field(
            &mut t,
            "mobile-to-desktop.capabilities.ciphers",
            &string_list(&names),
        );
    }
    context_fields(&mut t, "mobile-to-desktop", &hello_ctx);
    field(&mut t, "desktop-to-mobile.type", b"e2ee_ready");
    field(&mut t, "desktop-to-mobile.version", &2u32.to_be_bytes());
    field(
        &mut t,
        "desktop-to-mobile.desktop-public-key",
        &desktop_public_key,
    );
    field(&mut t, "desktop-to-mobile.client-nonce-echo", &client_nonce);
    field(&mut t, "desktop-to-mobile.desktop-nonce", &desktop_nonce);
    field(
        &mut t,
        "desktop-to-mobile.selection.framing",
        &2u32.to_be_bytes(),
    );
    field(
        &mut t,
        "desktop-to-mobile.selection.payload-kinds",
        &string_list(&["text", "binary"]),
    );
    if let Some(c) = cipher {
        field(
            &mut t,
            "desktop-to-mobile.selection.cipher",
            c.name().as_bytes(),
        );
    }
    context_fields(&mut t, "desktop-to-mobile", &hello_ctx);
    Some(Handshake {
        client_public_key,
        desktop_public_key,
        client_nonce,
        desktop_nonce,
        cipher,
        transcript: t,
    })
}

pub struct KeySchedule {
    pub mobile_to_desktop_key: [u8; 32],
    pub desktop_to_mobile_key: [u8; 32],
    pub session_id: [u8; 32],
    pub transcript_hash: [u8; 32],
}

pub fn derive_key_schedule(
    shared_secret: &[u8; 32],
    transcript: &[u8],
    client_nonce: &[u8; 32],
    desktop_nonce: &[u8; 32],
) -> KeySchedule {
    let transcript_hash: [u8; 32] = Sha256::digest(transcript).into();
    let salt = Sha256::new()
        .chain_update(SALT_LABEL)
        .chain_update(client_nonce)
        .chain_update(desktop_nonce)
        .finalize();
    let info = [INFO_LABEL, &transcript_hash].concat();
    let mut okm = [0u8; 96];
    Hkdf::<Sha256>::new(Some(&salt), shared_secret)
        .expand(&info, &mut okm)
        .expect("96 bytes is a valid hkdf-sha256 length");
    let part = |i: usize| -> [u8; 32] { okm[i * 32..i * 32 + 32].try_into().unwrap() };
    KeySchedule {
        mobile_to_desktop_key: part(0),
        desktop_to_mobile_key: part(1),
        session_id: part(2),
        transcript_hash,
    }
}

fn header(sid: &[u8; 32], dir: Direction, kind: PayloadKind, counter: u64) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[..32].copy_from_slice(sid);
    h[32] = direction_byte(dir);
    h[33] = kind_byte(kind);
    h[34..].copy_from_slice(&counter.to_be_bytes());
    h
}

fn nonce24(sid: &[u8; 32], dir: Direction, kind: PayloadKind, counter: u64) -> [u8; NONCE_LEN] {
    let mut n = [0u8; NONCE_LEN];
    n[..12].copy_from_slice(&sid[..12]);
    n[12] = FRAME_VERSION;
    n[13] = direction_byte(dir);
    n[14] = kind_byte(kind);
    n[16..].copy_from_slice(&counter.to_be_bytes());
    n
}

fn iv12(sid: &[u8; 32], dir: Direction, kind: PayloadKind, counter: u64) -> [u8; IV_LEN] {
    let mut iv = [0u8; IV_LEN];
    iv[0] = sid[0];
    iv[1] = sid[1];
    iv[2] = FRAME_VERSION;
    iv[3] = (direction_byte(dir) << 1) | kind_byte(kind);
    iv[4..].copy_from_slice(&counter.to_be_bytes());
    iv
}

/// One direction of an established session; the counter is the only nonce source.
pub struct FrameChannel {
    key: [u8; 32],
    session_id: [u8; 32],
    direction: Direction,
    cipher: Cipher,
    counter: u64,
}

impl FrameChannel {
    pub fn new(key: [u8; 32], session_id: [u8; 32], direction: Direction, cipher: Cipher) -> Self {
        Self {
            key,
            session_id,
            direction,
            cipher,
            counter: 0,
        }
    }

    /// Fails closed instead of reusing a nonce when the counter is exhausted.
    pub fn seal(&mut self, kind: PayloadKind, payload: &[u8]) -> Option<Vec<u8>> {
        let frame = seal_frame(
            self.cipher,
            &self.key,
            &self.session_id,
            self.direction,
            kind,
            self.counter,
            payload,
        );
        self.counter = self.counter.checked_add(1)?;
        Some(frame)
    }

    /// The counter advances only after a frame authenticates, so replays and gaps stay rejected.
    pub fn open(&mut self, kind: PayloadKind, frame: &[u8]) -> Option<Vec<u8>> {
        let plain = open_frame(
            self.cipher,
            &self.key,
            &self.session_id,
            self.direction,
            kind,
            self.counter,
            frame,
        )?;
        self.counter = self.counter.checked_add(1)?;
        Some(plain)
    }
}

pub fn seal_frame(
    cipher: Cipher,
    key: &[u8; 32],
    sid: &[u8; 32],
    dir: Direction,
    kind: PayloadKind,
    counter: u64,
    payload: &[u8],
) -> Vec<u8> {
    match cipher {
        Cipher::Aes256Gcm => {
            let iv = iv12(sid, dir, kind, counter);
            let aad = header(sid, dir, kind, counter);
            let mut buf = payload.to_vec();
            let tag = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key))
                .encrypt_in_place_detached(GcmNonce::from_slice(&iv), &aad, &mut buf)
                .expect("aes-gcm encrypt is infallible for in-memory buffers");
            [&iv[..], &tag[..], &buf].concat()
        }
        Cipher::Xsalsa20Poly1305 => {
            let nonce = nonce24(sid, dir, kind, counter);
            let mut buf = [&header(sid, dir, kind, counter)[..], payload].concat();
            let tag = XSalsa20Poly1305::new(key.into())
                .encrypt_in_place_detached((&nonce).into(), b"", &mut buf)
                .expect("secretbox encrypt is infallible for in-memory buffers");
            [&nonce[..], &tag[..], &buf].concat()
        }
    }
}

pub fn open_frame(
    cipher: Cipher,
    key: &[u8; 32],
    sid: &[u8; 32],
    dir: Direction,
    kind: PayloadKind,
    expected_counter: u64,
    frame: &[u8],
) -> Option<Vec<u8>> {
    match cipher {
        Cipher::Aes256Gcm => {
            if frame.len() < IV_LEN + TAG_LEN {
                return None;
            }
            let iv = iv12(sid, dir, kind, expected_counter);
            if !bool::from(frame[..IV_LEN].ct_eq(&iv)) {
                return None;
            }
            let aad = header(sid, dir, kind, expected_counter);
            let mut buf = frame[IV_LEN + TAG_LEN..].to_vec();
            Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key))
                .decrypt_in_place_detached(
                    GcmNonce::from_slice(&iv),
                    &aad,
                    &mut buf,
                    (&frame[IV_LEN..IV_LEN + TAG_LEN]).into(),
                )
                .ok()?;
            Some(buf)
        }
        Cipher::Xsalsa20Poly1305 => {
            if frame.len() < NONCE_LEN + TAG_LEN + HEADER_LEN {
                return None;
            }
            let nonce = nonce24(sid, dir, kind, expected_counter);
            if !bool::from(frame[..NONCE_LEN].ct_eq(&nonce)) {
                return None;
            }
            let mut buf = frame[NONCE_LEN + TAG_LEN..].to_vec();
            XSalsa20Poly1305::new(key.into())
                .decrypt_in_place_detached(
                    (&nonce).into(),
                    b"",
                    &mut buf,
                    (&frame[NONCE_LEN..NONCE_LEN + TAG_LEN]).into(),
                )
                .ok()?;
            let expected = header(sid, dir, kind, expected_counter);
            if !bool::from(buf[..HEADER_LEN].ct_eq(&expected)) {
                return None;
            }
            Some(buf.split_off(HEADER_LEN))
        }
    }
}
