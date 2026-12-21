//! OpenSSH `known_hosts` parsing and lookup matching OpenSSH 10.2p1 / Orca behavior.

use std::collections::HashSet;
use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::config::{SshResolvedConfig, home_dir, ssh_host_glob_matches};

type HmacSha1 = Hmac<Sha1>;

const HASH_MAGIC: &str = "|1|";
const SHA1_DIGEST_BYTES: usize = 20;
const MAX_KEY_TYPE_BYTES: usize = 64;
const EXPLICIT_NONE: &str = "none";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownHostsOutcome {
    Match,
    Mismatch,
    Revoked,
    CaOnly,
    UnknownTypeKnownHost,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownHostsMarker {
    Revoked,
    CertAuthority,
}

#[derive(Debug, Clone)]
pub struct HashedHostPattern {
    pub salt: [u8; SHA1_DIGEST_BYTES],
    pub hash: [u8; SHA1_DIGEST_BYTES],
}

#[derive(Debug, Clone)]
pub struct KnownHostsEntry {
    pub marker: Option<KnownHostsMarker>,
    pub patterns: Vec<String>,
    pub negations: Vec<String>,
    pub hashed: Option<HashedHostPattern>,
    pub key_type: String,
    pub key: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct KnownHostsQuery<'a> {
    pub host: &'a str,
    pub port: u16,
    pub key_type: &'a str,
    pub key: &'a [u8],
    pub is_host_key_alias: bool,
}

#[derive(Debug, Clone, Default)]
pub struct KnownHostsEvidence {
    pub entries: Vec<KnownHostsEntry>,
    pub unreadable_file_count: usize,
}

/// Reads the wire-encoded algorithm name from an SSH public key blob.
pub fn read_host_key_type(key: &[u8]) -> Option<&str> {
    if key.len() < 4 {
        return None;
    }
    let len = u32::from_be_bytes([key[0], key[1], key[2], key[3]]) as usize;
    if len == 0 || len > MAX_KEY_TYPE_BYTES || 4 + len > key.len() {
        return None;
    }
    std::str::from_utf8(&key[4..4 + len]).ok()
}

/// Ensures the entire blob is a sequence of well-formed length-prefixed fields with no trailing bytes.
fn is_well_formed_host_key_blob(key: &[u8]) -> bool {
    let mut offset = 0usize;
    while offset < key.len() {
        if offset + 4 > key.len() {
            return false;
        }
        let field_len = u32::from_be_bytes([
            key[offset],
            key[offset + 1],
            key[offset + 2],
            key[offset + 3],
        ]) as usize;
        offset += 4;
        if field_len > key.len() - offset {
            return false;
        }
        offset += field_len;
    }
    offset == key.len()
}

/// Formats `SHA256:<unpadded-base64>` matching `ssh-keygen -lf`.
pub fn format_host_key_fingerprint(key_blob: &[u8]) -> String {
    let digest = Sha256::digest(key_blob);
    format!("SHA256:{}", STANDARD_NO_PAD.encode(digest))
}

/// Rejects non-canonical base64 (padding, whitespace, or non-zero trailing bits).
fn decode_canonical_base64(raw: &str) -> Option<Vec<u8>> {
    let decoded = STANDARD.decode(raw).ok()?;
    if decoded.is_empty() {
        return None;
    }
    (STANDARD.encode(&decoded) == raw).then_some(decoded)
}

fn parse_hashed_patterns(field: &str) -> Option<HashedHostPattern> {
    let parts: Vec<&str> = field.split('|').collect();
    if parts.len() != 4 || !parts[0].is_empty() || parts[1] != "1" {
        return None;
    }
    let salt_vec = decode_canonical_base64(parts[2])?;
    let hash_vec = decode_canonical_base64(parts[3])?;
    let salt: [u8; SHA1_DIGEST_BYTES] = salt_vec.try_into().ok()?;
    let hash: [u8; SHA1_DIGEST_BYTES] = hash_vec.try_into().ok()?;
    Some(HashedHostPattern { salt, hash })
}

pub fn parse_known_hosts_line(line: &str) -> Option<KnownHostsEntry> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let fields: Vec<&str> = trimmed.split_whitespace().collect();
    let mut idx = 0usize;
    let marker = if let Some(first) = fields.get(idx)
        && first.starts_with('@')
    {
        idx += 1;
        match *first {
            "@revoked" => Some(KnownHostsMarker::Revoked),
            "@cert-authority" => Some(KnownHostsMarker::CertAuthority),
            // Unknown markers may restrict trust; never honor them as unmarked lines.
            _ => return None,
        }
    } else {
        None
    };

    let host_field = *fields.get(idx)?;
    let key_type = *fields.get(idx + 1)?;
    let key_b64 = *fields.get(idx + 2)?;

    let key = decode_canonical_base64(key_b64)?;
    if read_host_key_type(&key) != Some(key_type) || !is_well_formed_host_key_blob(&key) {
        return None;
    }

    if host_field.starts_with(HASH_MAGIC) {
        let hashed = parse_hashed_patterns(host_field)?;
        return Some(KnownHostsEntry {
            marker,
            patterns: Vec::new(),
            negations: Vec::new(),
            hashed: Some(hashed),
            key_type: key_type.to_string(),
            key,
        });
    }

    let mut patterns = Vec::new();
    let mut negations = Vec::new();
    for raw in host_field.split(',') {
        let pat = raw.trim().to_ascii_lowercase();
        if pat.is_empty() {
            continue;
        }
        if let Some(neg) = pat.strip_prefix('!') {
            negations.push(neg.to_string());
        } else {
            patterns.push(pat);
        }
    }
    if patterns.is_empty() && negations.is_empty() {
        return None;
    }
    Some(KnownHostsEntry {
        marker,
        patterns,
        negations,
        hashed: None,
        key_type: key_type.to_string(),
        key,
    })
}

pub fn parse_known_hosts(contents: &str) -> Vec<KnownHostsEntry> {
    contents
        .lines()
        .filter_map(parse_known_hosts_line)
        .collect()
}

fn pattern_matches(pattern: &str, candidate: &str) -> bool {
    if pattern.contains('*') || pattern.contains('?') {
        ssh_host_glob_matches(pattern, candidate)
    } else {
        pattern == candidate
    }
}

fn entry_matches_candidate(entry: &KnownHostsEntry, candidate: &str) -> bool {
    if let Some(hashed) = &entry.hashed {
        let Ok(mut mac) = HmacSha1::new_from_slice(&hashed.salt) else {
            return false;
        };
        mac.update(candidate.as_bytes());
        let digest = mac.finalize().into_bytes();
        return digest.as_slice().ct_eq(&hashed.hash).into();
    }
    if entry
        .negations
        .iter()
        .any(|p| pattern_matches(p, candidate))
    {
        return false;
    }
    entry.patterns.iter().any(|p| pattern_matches(p, candidate))
}

/// Ordered candidate passes: `[host]:port` then bare `host` off port 22; `HostKeyAlias` skips port qualification.
pub fn host_candidate_passes(host: &str, port: u16, is_host_key_alias: bool) -> Vec<String> {
    let lower = host.to_ascii_lowercase();
    if port == 22 || is_host_key_alias {
        vec![lower]
    } else {
        vec![format!("[{lower}]:{port}"), lower]
    }
}

pub fn match_known_hosts(
    entries: &[KnownHostsEntry],
    query: &KnownHostsQuery<'_>,
) -> KnownHostsOutcome {
    let passes = host_candidate_passes(query.host, query.port, query.is_host_key_alias);

    // Revocation resolves first across every pass so line order cannot weaken it.
    for candidate in &passes {
        for entry in entries {
            if entry.marker == Some(KnownHostsMarker::Revoked)
                && entry_matches_candidate(entry, candidate)
                && entry.key == query.key
            {
                return KnownHostsOutcome::Revoked;
            }
        }
    }

    let mut saw_cert_authority = false;

    for (pass_idx, candidate) in passes.iter().enumerate() {
        let mut saw_same_type = false;
        let mut saw_plain = false;

        for entry in entries {
            if entry.marker == Some(KnownHostsMarker::Revoked)
                || !entry_matches_candidate(entry, candidate)
            {
                continue;
            }
            if entry.marker == Some(KnownHostsMarker::CertAuthority) {
                saw_cert_authority = true;
                continue;
            }
            if entry.key == query.key {
                return KnownHostsOutcome::Match;
            }
            saw_plain = true;
            saw_same_type |= entry.key_type == query.key_type;
        }

        // Any plain entry in pass 0 blocks bare fallback, even another key type.
        if pass_idx == 0 && saw_plain {
            return if saw_same_type {
                KnownHostsOutcome::Mismatch
            } else {
                KnownHostsOutcome::UnknownTypeKnownHost
            };
        }
    }

    if saw_cert_authority {
        KnownHostsOutcome::CaOnly
    } else {
        KnownHostsOutcome::Unknown
    }
}

/// Promotes known key types to the front of algorithm negotiation to prevent alternate-type downgrade.
pub fn order_server_host_key_algorithms(
    entries: &[KnownHostsEntry],
    host: &str,
    port: u16,
    supported: &[String],
    stored_key_types: &[String],
    is_host_key_alias: bool,
) -> Option<Vec<String>> {
    let mut known: HashSet<&str> = stored_key_types.iter().map(String::as_str).collect();
    for entry in entries {
        if entry.marker == Some(KnownHostsMarker::Revoked) {
            continue;
        }
        let outcome = match_known_hosts(
            std::slice::from_ref(entry),
            &KnownHostsQuery {
                host,
                port,
                key_type: &entry.key_type,
                key: &entry.key,
                is_host_key_alias,
            },
        );
        if outcome == KnownHostsOutcome::Match {
            known.insert(&entry.key_type);
        }
    }
    if known.is_empty() {
        return None;
    }
    let preferred: Vec<String> = supported
        .iter()
        .filter(|alg| {
            known.contains(alg.as_str())
                || (known.contains("ssh-rsa") && alg.starts_with("rsa-sha2-"))
        })
        .cloned()
        .collect();
    if preferred.is_empty() {
        return None;
    }
    let preferred_set: HashSet<&str> = preferred.iter().map(String::as_str).collect();
    let mut ordered = preferred;
    for alg in supported {
        if !preferred_set.contains(alg.as_str()) {
            ordered.push(alg.clone());
        }
    }
    Some(ordered)
}

pub fn default_known_hosts_files() -> Vec<PathBuf> {
    let home = home_dir();
    vec![
        home.join(".ssh").join("known_hosts"),
        home.join(".ssh").join("known_hosts2"),
    ]
}

pub async fn resolve_known_hosts_files(resolved: Option<&SshResolvedConfig>) -> Vec<PathBuf> {
    let Some(r) = resolved else {
        return default_known_hosts_files();
    };
    let reported: Vec<&str> = r
        .user_known_hosts_files
        .iter()
        .chain(r.global_known_hosts_files.iter())
        .map(String::as_str)
        .filter(|p| *p != EXPLICIT_NONE)
        .collect();
    if reported.is_empty() {
        return default_known_hosts_files();
    }
    let rejoined = rejoin_space_split_paths(&reported).await;
    let mut seen = HashSet::new();
    rejoined
        .into_iter()
        .filter(|p| seen.insert(p.clone()))
        .map(PathBuf::from)
        .collect()
}

async fn rejoin_space_split_paths(paths: &[&str]) -> Vec<String> {
    if paths.len() < 2 {
        return paths.iter().map(|s| (*s).to_string()).collect();
    }
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < paths.len() {
        let mut consumed = 0usize;
        for end in (i + 1..=paths.len()).rev() {
            let candidate = paths[i..end].join(" ");
            if tokio::fs::metadata(&candidate).await.is_ok() {
                out.push(candidate);
                consumed = end - i;
                break;
            }
        }
        if consumed == 0 {
            out.push(paths[i].to_string());
            consumed = 1;
        }
        i += consumed;
    }
    out
}

pub async fn load_known_hosts_evidence(files: &[PathBuf]) -> KnownHostsEvidence {
    let mut entries = Vec::new();
    let mut unreadable_file_count = 0usize;
    for path in files {
        match tokio::fs::read_to_string(path).await {
            Ok(contents) => entries.extend(parse_known_hosts(&contents)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => unreadable_file_count += 1,
        }
    }
    KnownHostsEvidence {
        entries,
        unreadable_file_count,
    }
}

pub fn resolve_known_hosts_lookup_host<'a>(
    resolved: Option<&'a SshResolvedConfig>,
    dialed_host: &'a str,
) -> (&'a str, bool) {
    if let Some(alias) = resolved.and_then(|r| r.host_key_alias.as_deref())
        && !alias.is_empty()
    {
        (alias, true)
    } else {
        (dialed_host, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_fake_ed25519_blob(seed: u8) -> Vec<u8> {
        let key_type = b"ssh-ed25519";
        let key_bytes = [seed; 32];
        let mut blob = Vec::new();
        blob.extend_from_slice(&(key_type.len() as u32).to_be_bytes());
        blob.extend_from_slice(key_type);
        blob.extend_from_slice(&(key_bytes.len() as u32).to_be_bytes());
        blob.extend_from_slice(&key_bytes);
        blob
    }

    fn make_hashed_host(host: &str, salt: [u8; 20]) -> String {
        let mut mac = HmacSha1::new_from_slice(&salt).unwrap();
        mac.update(host.as_bytes());
        let hash = mac.finalize().into_bytes();
        format!("|1|{}|{}", STANDARD.encode(salt), STANDARD.encode(hash))
    }

    #[test]
    fn parses_plain_hashed_and_revoked_lines() {
        let k1 = make_fake_ed25519_blob(1);
        let k2 = make_fake_ed25519_blob(2);
        let hashed = make_hashed_host("[127.0.0.1]:2222", [7u8; 20]);
        let content = format!(
            "# comment\n\
             {} ssh-ed25519 {}\n\
             @revoked 127.0.0.1 ssh-ed25519 {}\n\
             @unknown-marker 127.0.0.1 ssh-ed25519 {}\n",
            hashed,
            STANDARD.encode(&k1),
            STANDARD.encode(&k2),
            STANDARD.encode(&k1),
        );
        let entries = parse_known_hosts(&content);
        assert_eq!(entries.len(), 2);

        assert_eq!(
            match_known_hosts(
                &entries,
                &KnownHostsQuery {
                    host: "127.0.0.1",
                    port: 2222,
                    key_type: "ssh-ed25519",
                    key: &k1,
                    is_host_key_alias: false,
                }
            ),
            KnownHostsOutcome::Match
        );
        assert_eq!(
            match_known_hosts(
                &entries,
                &KnownHostsQuery {
                    host: "127.0.0.1",
                    port: 2222,
                    key_type: "ssh-ed25519",
                    key: &k2,
                    is_host_key_alias: false,
                }
            ),
            KnownHostsOutcome::Revoked
        );
    }

    #[test]
    fn rejects_trailing_bytes_and_mismatched_key_type() {
        let mut bad = make_fake_ed25519_blob(3);
        bad.push(0);
        let line = format!("host.example ssh-ed25519 {}", STANDARD.encode(&bad));
        assert!(parse_known_hosts_line(&line).is_none());

        let good = make_fake_ed25519_blob(4);
        let wrong_type = format!("host.example ssh-rsa {}", STANDARD.encode(&good));
        assert!(parse_known_hosts_line(&wrong_type).is_none());
    }

    #[test]
    fn negation_vetoes_entire_line() {
        let k = make_fake_ed25519_blob(9);
        let line = format!("*.lan,!bad.lan ssh-ed25519 {}", STANDARD.encode(&k));
        let entries = parse_known_hosts(&line);
        assert_eq!(
            match_known_hosts(
                &entries,
                &KnownHostsQuery {
                    host: "bad.lan",
                    port: 22,
                    key_type: "ssh-ed25519",
                    key: &k,
                    is_host_key_alias: false,
                }
            ),
            KnownHostsOutcome::Unknown
        );
        assert_eq!(
            match_known_hosts(
                &entries,
                &KnownHostsQuery {
                    host: "good.lan",
                    port: 22,
                    key_type: "ssh-ed25519",
                    key: &k,
                    is_host_key_alias: false,
                }
            ),
            KnownHostsOutcome::Match
        );
    }

    #[test]
    fn non_default_port_blocks_bare_fallback_on_different_key_type() {
        let k1 = make_fake_ed25519_blob(5);
        let k2 = make_fake_ed25519_blob(6);
        let line = format!("[host.example]:2222 ssh-ed25519 {}", STANDARD.encode(&k1));
        let entries = parse_known_hosts(&line);
        assert_eq!(
            match_known_hosts(
                &entries,
                &KnownHostsQuery {
                    host: "host.example",
                    port: 2222,
                    key_type: "ssh-rsa",
                    key: &k2,
                    is_host_key_alias: false,
                }
            ),
            KnownHostsOutcome::UnknownTypeKnownHost
        );
    }
}
