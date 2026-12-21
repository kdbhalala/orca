//! Desktop side of the direct E2EE v2 session: hello in, ready out, token auth, sealed frames.
use crate::{
    legacy::generate_key_pair,
    v2::{Cipher, Direction, FrameChannel, PayloadKind, derive_key_schedule, validate_handshake},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use curve25519_dalek::montgomery::MontgomeryPoint;
use salsa20::{
    cipher::{consts::U10, generic_array::GenericArray},
    hsalsa,
};
use serde_json::{Value, json};

/// `nacl.box.before`: HSalsa20 over the X25519 secret.
pub fn box_shared_secret(our_secret: &[u8; 32], peer_public: &[u8; 32]) -> [u8; 32] {
    let point = MontgomeryPoint(*peer_public).mul_clamped(*our_secret);
    let key = GenericArray::from(point.to_bytes());
    hsalsa::<U10>(&key, &GenericArray::default()).into()
}

pub struct HostKeys {
    pub secret: [u8; 32],
    pub public: [u8; 32],
}

pub fn new_host_keys() -> HostKeys {
    let pair = generate_key_pair();
    HostKeys {
        secret: pair.secret,
        public: pair.public,
    }
}

pub struct Session {
    rx: FrameChannel,
    tx: FrameChannel,
    pub transcript_hash_b64: String,
}

/// A parsed `e2ee_auth`; only token credentials are accepted on the desktop.
#[derive(Debug, PartialEq, Eq)]
pub struct TokenAuth {
    pub device_token: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ClassifiedAuth {
    Token {
        device_token: String,
        client_capabilities: Vec<String>,
    },
    DeviceKey {
        device_id: String,
        device_proof_b64: String,
        client_capabilities: Vec<String>,
    },
}

const MAX_AUTH_TOKEN: usize = 512;
const MAX_DEVICE_ID: usize = 128;

fn parse_client_capabilities(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

impl Session {
    /// Direct transport only. Returns the plaintext `e2ee_ready` and the keyed session.
    pub fn accept_hello(hello: &Value, host: &HostKeys) -> Option<(Value, Session)> {
        let ctx = hello.get("context")?;
        if ctx.get("transport")? != "direct" || ctx.get("relayHostId").is_some() {
            return None;
        }
        let offered = hello["capabilities"]["ciphers"].as_array();
        let cipher = offered.map(|list| {
            if list.iter().any(|c| c == "aes-256-gcm") {
                "aes-256-gcm"
            } else {
                "xsalsa20-poly1305"
            }
        });
        let mut desktop_nonce = [0u8; 32];
        getrandom::fill(&mut desktop_nonce).ok()?;
        let mut selection = json!({"framing": 2, "payloadKinds": ["text", "binary"]});
        if let Some(c) = cipher {
            selection["cipher"] = json!(c);
        }
        let ready = json!({
            "type": "e2ee_ready",
            "v": 2,
            "desktopPublicKeyB64": STANDARD.encode(host.public),
            "clientNonceB64": hello["clientNonceB64"],
            "desktopNonceB64": STANDARD.encode(desktop_nonce),
            "selection": selection,
            "context": ctx,
        });
        let hs = validate_handshake(hello, &ready)?;
        let shared = box_shared_secret(&host.secret, &hs.client_public_key);
        let ks = derive_key_schedule(
            &shared,
            hs.transcript(),
            &hs.client_nonce,
            &hs.desktop_nonce,
        );
        let cipher = hs.cipher.unwrap_or(Cipher::Xsalsa20Poly1305);
        let channel = |key, dir| FrameChannel::new(key, ks.session_id, dir, cipher);
        let session = Session {
            rx: channel(ks.mobile_to_desktop_key, Direction::MobileToDesktop),
            tx: channel(ks.desktop_to_mobile_key, Direction::DesktopToMobile),
            transcript_hash_b64: STANDARD.encode(ks.transcript_hash),
        };
        Some((ready, session))
    }

    pub fn open_text(&mut self, frame_b64: &str) -> Option<String> {
        if frame_b64.len() > crate::legacy::MAX_ENCRYPTED_BASE64_CHARS + 128 {
            return None;
        }
        let frame = STANDARD.decode(frame_b64).ok()?;
        String::from_utf8(self.rx.open(PayloadKind::Text, &frame)?).ok()
    }

    pub fn open_binary(&mut self, frame: &[u8]) -> Option<Vec<u8>> {
        self.rx.open(PayloadKind::Binary, frame)
    }

    pub fn seal_text(&mut self, plaintext: &str) -> Option<String> {
        let frame = self.tx.seal(PayloadKind::Text, plaintext.as_bytes())?;
        Some(STANDARD.encode(frame))
    }

    pub fn seal_binary(&mut self, plaintext: &[u8]) -> Option<Vec<u8>> {
        self.tx.seal(PayloadKind::Binary, plaintext)
    }

    /// Accepts token or device-key auth matching `classifyE2EEAuth` for direct v2 sockets.
    pub fn classify_auth(&self, plaintext: &str) -> Option<ClassifiedAuth> {
        let auth: Value = serde_json::from_str(plaintext).ok()?;
        let o = auth.as_object()?;
        if auth["type"] != "e2ee_auth"
            || auth["v"] != 2
            || auth["transcriptHashB64"] != self.transcript_hash_b64.as_str()
        {
            return None;
        }
        let client_capabilities = parse_client_capabilities(o.get("clientCapabilities"));
        let has_token = o.contains_key("deviceToken");
        let has_key = o.contains_key("deviceId") || o.contains_key("deviceProofB64");
        if has_token && !has_key {
            let known = [
                "type",
                "v",
                "transcriptHashB64",
                "deviceToken",
                "clientCapabilities",
            ];
            if o.keys().any(|k| !known.contains(&k.as_str())) {
                return None;
            }
            let token = auth["deviceToken"].as_str()?;
            return (!token.is_empty() && token.len() <= MAX_AUTH_TOKEN).then(|| {
                ClassifiedAuth::Token {
                    device_token: token.to_owned(),
                    client_capabilities,
                }
            });
        }
        if has_key && !has_token {
            let known = [
                "type",
                "v",
                "transcriptHashB64",
                "deviceId",
                "deviceProofB64",
                "clientCapabilities",
            ];
            if o.keys().any(|k| !known.contains(&k.as_str())) {
                return None;
            }
            let device_id = auth["deviceId"].as_str()?;
            let proof = auth["deviceProofB64"].as_str()?;
            if device_id.is_empty()
                || device_id.len() > MAX_DEVICE_ID
                || !crate::device_key::is_device_proof_b64(proof)
            {
                return None;
            }
            return Some(ClassifiedAuth::DeviceKey {
                device_id: device_id.to_owned(),
                device_proof_b64: proof.to_owned(),
                client_capabilities,
            });
        }
        None
    }

    /// Accepts exactly `{type, v:2, transcriptHashB64, deviceToken[, clientCapabilities]}`.
    pub fn parse_auth(&self, plaintext: &str) -> Option<TokenAuth> {
        match self.classify_auth(plaintext)? {
            ClassifiedAuth::Token { device_token, .. } => Some(TokenAuth { device_token }),
            ClassifiedAuth::DeviceKey { .. } => None,
        }
    }

    pub fn authenticated_message(&self) -> String {
        json!({"type": "e2ee_authenticated", "v": 2, "transcriptHashB64": self.transcript_hash_b64})
            .to_string()
    }
}

pub fn error_message(code: &str) -> String {
    json!({"type": "e2ee_error", "error": {"code": code}}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy::{derive_shared_key, open_bytes, seal_bytes};
    use crypto_secretbox::{KeyInit, XSalsa20Poly1305, aead::Aead};

    #[test]
    fn raw_shared_secret_matches_nacl_box_before() {
        let (a, b) = (new_host_keys(), new_host_keys());
        let raw = box_shared_secret(&a.secret, &b.public);
        assert_eq!(raw, box_shared_secret(&b.secret, &a.public));
        let sealed = seal_bytes(&derive_shared_key(&a.secret, &b.public), b"hello");
        let (nonce, body) = sealed.split_at(24);
        let opened = XSalsa20Poly1305::new((&raw).into())
            .decrypt(nonce.into(), body)
            .expect("same key");
        assert_eq!(opened, b"hello");
        assert!(open_bytes(&derive_shared_key(&b.secret, &a.public), &sealed).is_some());
    }

    #[test]
    fn auth_must_name_this_transcript_and_carry_only_token_keys() {
        let host = new_host_keys();
        let mut hello: Value = serde_json::from_str(include_str!("../tests/vectors.json"))
            .map(|v: Value| v["hello"].clone())
            .expect("vectors");
        hello["context"] = json!({"protocol":"orca-mobile-e2ee","initiator":"mobile",
            "responder":"desktop","transport":"direct"});
        let (_, session) = Session::accept_hello(&hello, &host).expect("hello accepted");
        let t = &session.transcript_hash_b64;
        let ok = json!({"type":"e2ee_auth","v":2,"transcriptHashB64":t,"deviceToken":"abc"});
        assert!(session.parse_auth(&ok.to_string()).is_some());
        let wrong = json!({"type":"e2ee_auth","v":2,"transcriptHashB64":"x","deviceToken":"abc"});
        assert!(session.parse_auth(&wrong.to_string()).is_none());
        let extra =
            json!({"type":"e2ee_auth","v":2,"transcriptHashB64":t,"deviceToken":"abc","x":1});
        assert!(session.parse_auth(&extra.to_string()).is_none());
    }
}
