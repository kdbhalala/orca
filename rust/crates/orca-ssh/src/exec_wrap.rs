use std::io::Write;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use flate2::Compression;
use flate2::write::GzEncoder;

pub const POSIX_PRINTF_RECORD_MAX_BYTES: usize = 1_024;
const REMOTE_COMMAND_COMPRESSION_THRESHOLD_BYTES: usize = 8_000;
pub const REMOTE_COMMAND_DECODER_UNAVAILABLE_EXIT: u32 = 125;
pub const REMOTE_COMMAND_DECODER_UNAVAILABLE: &str = "ORCA_COMMAND_DECODER_UNAVAILABLE";

pub fn quote_posix_shell(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

pub fn encode_posix_printf_records(command: &str) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut chunk = String::new();
    let mut chunk_bytes = 0usize;

    for ch in command.chars() {
        let code = ch as u32;
        let is_safe_printable_ascii =
            (0x20..=0x7e).contains(&code) && !matches!(code, 0x21 | 0x27 | 0x5c);
        let encoded = if code > 0x7f || is_safe_printable_ascii {
            ch.to_string()
        } else {
            format!("\\0{code:03o}")
        };
        let encoded_len = encoded.len();
        if chunk_bytes + encoded_len > POSIX_PRINTF_RECORD_MAX_BYTES {
            chunks.push(std::mem::take(&mut chunk));
            chunk_bytes = 0;
        }
        chunk.push_str(&encoded);
        chunk_bytes += encoded_len;
    }
    chunks.push(chunk);
    chunks
}

/// Wraps a command for POSIX `/bin/sh` exec, matching `ssh-posix-command-wrapper.ts`.
/// csh/tcsh split multiline exec strings; bounded `printf %b` chunks preserve stdin.
pub fn wrap_remote_command_for_posix_shell(command: &str, compress: bool) -> String {
    let encoded_chunks = encode_posix_printf_records(command);
    let run_decoded = "decoded=${decoded%_}; exec /bin/sh -c \"$decoded\"";
    let decode_and_run =
        format!("decoded=$(printf %b \"$@\" && printf _) || exit $?; {run_decoded}");
    let chunk_args = encoded_chunks
        .iter()
        .map(|c| quote_posix_shell(c))
        .collect::<Vec<_>>()
        .join(" ");
    let wrapped = format!(
        "exec /bin/sh -c {} orca-command {chunk_args}",
        quote_posix_shell(&decode_and_run)
    );

    if !compress || wrapped.len() <= REMOTE_COMMAND_COMPRESSION_THRESHOLD_BYTES {
        return wrapped;
    }

    let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
    if encoder.write_all(command.as_bytes()).is_err() {
        return wrapped;
    }
    let Ok(compressed_bytes) = encoder.finish() else {
        return wrapped;
    };
    let compressed_b64 = STANDARD.encode(compressed_bytes);
    let compressed_args = encode_posix_printf_records(&compressed_b64)
        .iter()
        .map(|c| quote_posix_shell(c))
        .collect::<Vec<_>>()
        .join(" ");
    let decompress_and_run = format!(
        "command -v base64 >/dev/null 2>&1 && command -v gzip >/dev/null 2>&1 || \
{{ echo {REMOTE_COMMAND_DECODER_UNAVAILABLE} >&2; exit {REMOTE_COMMAND_DECODER_UNAVAILABLE_EXIT}; }}; \
decoded=$(printf %s \"$@\" | {{ base64 -d 2>/dev/null || base64 -D; }} | gzip -dc && printf _) || \
exit $?; {run_decoded}"
    );
    let compressed_wrapped = format!(
        "exec /bin/sh -c {} orca-command {compressed_args}",
        quote_posix_shell(&decompress_and_run)
    );
    if compressed_wrapped.len() < wrapped.len() {
        compressed_wrapped
    } else {
        wrapped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_shell_quote_escapes_single_quotes() {
        assert_eq!(quote_posix_shell("a'b"), "'a'\\''b'");
    }

    #[test]
    fn printf_encoding_escapes_bang_quote_backslash_and_newlines() {
        let chunks = encode_posix_printf_records("echo 'hi'!\n\\");
        assert_eq!(chunks, vec!["echo \\0047hi\\0047\\0041\\0012\\0134"]);
    }

    #[test]
    fn wrapper_uses_gzip_only_when_smaller_and_above_threshold() {
        let small = wrap_remote_command_for_posix_shell("echo hi", true);
        assert!(!small.contains("gzip -dc"));
        let large = "echo hello world\n".repeat(600);
        let wrapped = wrap_remote_command_for_posix_shell(&large, true);
        assert!(wrapped.contains("gzip -dc"));
    }
}
