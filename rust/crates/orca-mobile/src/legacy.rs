//! Legacy NaCl box framing: `base64(nonce24 || mac16 || ciphertext)` over the precomputed shared key.
use base64::{Engine, engine::general_purpose::STANDARD};
use crypto_box::{
    PublicKey, SalsaBox, SecretKey,
    aead::{Aead, Nonce},
};

pub const NONCE_LEN: usize = 24;
pub const OVERHEAD_LEN: usize = 16;
const MAX_TEXT_PLAINTEXT: usize = 4 * 1024 * 1024;
pub const MAX_ENCRYPTED_BASE64_CHARS: usize =
    (MAX_TEXT_PLAINTEXT + NONCE_LEN + OVERHEAD_LEN).div_ceil(3) * 4;

pub struct KeyPair {
    pub public: [u8; 32],
    pub secret: [u8; 32],
}

pub fn generate_key_pair() -> KeyPair {
    let secret = SecretKey::generate(&mut crypto_box::aead::OsRng);
    KeyPair {
        public: *secret.public_key().as_bytes(),
        secret: secret.to_bytes(),
    }
}

/// Mirrors `nacl.box.before`: the SalsaBox holds the HSalsa20-hashed X25519 secret.
pub struct SharedKey(SalsaBox);

pub fn derive_shared_key(our_secret: &[u8; 32], peer_public: &[u8; 32]) -> SharedKey {
    SharedKey(SalsaBox::new(
        &PublicKey::from(*peer_public),
        &SecretKey::from(*our_secret),
    ))
}

pub fn public_key_from_base64(value: &str) -> Result<[u8; 32], String> {
    if value.len() > 44 {
        return Err("Invalid public key: encoded value is too large".into());
    }
    let bytes = STANDARD.decode(value).map_err(|e| e.to_string())?;
    bytes
        .try_into()
        .map_err(|b: Vec<u8>| format!("Invalid public key: expected 32 bytes, got {}", b.len()))
}

pub fn public_key_to_base64(key: &[u8; 32]) -> String {
    STANDARD.encode(key)
}

/// Returns tweetnacl layout: nonce, then MAC, then ciphertext.
pub fn seal_bytes_with_nonce(
    key: &SharedKey,
    nonce: &[u8; NONCE_LEN],
    plaintext: &[u8],
) -> Vec<u8> {
    let sealed = key
        .0
        .encrypt(Nonce::<SalsaBox>::from_slice(nonce), plaintext)
        .expect("salsabox encrypt is infallible for in-memory buffers");
    // crypto_box returns mac || ciphertext, matching tweetnacl.
    let mut out = Vec::with_capacity(NONCE_LEN + sealed.len());
    out.extend_from_slice(nonce);
    out.extend_from_slice(&sealed);
    out
}

pub fn seal_bytes(key: &SharedKey, plaintext: &[u8]) -> Vec<u8> {
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::fill(&mut nonce).expect("os rng");
    seal_bytes_with_nonce(key, &nonce, plaintext)
}

/// Opens a bare `mac || ciphertext` box under an explicit nonce.
pub fn open_bytes_with_nonce(
    key: &SharedKey,
    nonce: &[u8; NONCE_LEN],
    ciphertext: &[u8],
) -> Option<Vec<u8>> {
    key.0
        .decrypt(Nonce::<SalsaBox>::from_slice(nonce), ciphertext)
        .ok()
}

pub fn open_bytes(key: &SharedKey, bundle: &[u8]) -> Option<Vec<u8>> {
    if bundle.len() < NONCE_LEN + OVERHEAD_LEN {
        return None;
    }
    let (nonce, ciphertext) = bundle.split_at(NONCE_LEN);
    key.0
        .decrypt(Nonce::<SalsaBox>::from_slice(nonce), ciphertext)
        .ok()
}

pub fn seal_text(key: &SharedKey, plaintext: &str) -> String {
    STANDARD.encode(seal_bytes(key, plaintext.as_bytes()))
}

pub fn open_text(key: &SharedKey, encrypted: &str) -> Option<String> {
    if encrypted.len() > MAX_ENCRYPTED_BASE64_CHARS {
        return None;
    }
    let raw = STANDARD.decode(encrypted).ok()?;
    String::from_utf8(open_bytes(key, &raw)?).ok()
}
