//! Typed parsers for git output. Ported from `src/shared/git/**`.

pub mod log;
pub mod refs;
pub mod status;
pub mod worktree;

/// Decode git's C-style quoted path (`"a\tb"`, `"\303\251"`). Port of `git-cquoted-path.ts`.
/// Unquoted input is returned unchanged.
pub fn decode_cquoted_path(raw: &str) -> String {
    let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return raw.to_owned();
    };
    let bytes = inner.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' || i + 1 >= bytes.len() {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        i += 1;
        let escaped = match bytes[i] {
            b'a' => Some(0x07),
            b'b' => Some(0x08),
            b'f' => Some(0x0c),
            b'n' => Some(b'\n'),
            b'r' => Some(b'\r'),
            b't' => Some(b'\t'),
            b'v' => Some(0x0b),
            b'\\' => Some(b'\\'),
            b'"' => Some(b'"'),
            _ => None,
        };
        if let Some(byte) = escaped {
            out.push(byte);
            i += 1;
        } else if bytes[i].is_ascii_digit() {
            let digits: Vec<u8> = bytes[i..]
                .iter()
                .take(3)
                .take_while(|b| (b'0'..=b'7').contains(b))
                .copied()
                .collect();
            let value = digits
                .iter()
                .fold(0u32, |acc, d| acc * 8 + u32::from(d - b'0'));
            out.push((value & 0xff) as u8);
            i += digits.len().max(1);
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::decode_cquoted_path;

    #[test]
    fn decodes_octal_utf8_and_escapes() {
        assert_eq!(
            decode_cquoted_path("\"caf\\303\\251\\t.txt\""),
            "café\t.txt"
        );
        assert_eq!(decode_cquoted_path("plain name"), "plain name");
    }
}
