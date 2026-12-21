//! Byte-level OSC scanner for the sequences Orca reads outside the grid:
//! title (0/1/2), cwd (7), agent status (9999), program status (7501), prompt start (133;A).
//! Mirrors `terminal-osc-cwd-title-scanner.ts`, `agent-status-osc.ts`, `program-status/osc-scanner.ts`.

const MAX_BODY: usize = 64 * 1024;
const MAX_TITLE_CHARS: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OscEvent {
    Title(String),
    /// Decoded POSIX path from an OSC 7 `file://` URI.
    Cwd(String),
    /// Raw body after `9999;` (parsed by the agent-status layer).
    AgentStatus(Vec<u8>),
    /// Raw body after `7501;`.
    ProgramStatus(Vec<u8>),
    PromptStart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Esc,
    Body,
    BodyEsc,
}

/// Stateful across chunks: a sequence split anywhere is completed by the next chunk.
#[derive(Debug)]
pub struct OscScanner {
    state: State,
    body: Vec<u8>,
    overflow: bool,
}

impl Default for OscScanner {
    fn default() -> Self {
        Self {
            state: State::Ground,
            body: Vec::new(),
            overflow: false,
        }
    }
}

impl OscScanner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn scan(&mut self, data: &[u8], out: &mut Vec<OscEvent>) {
        for &b in data {
            match self.state {
                State::Ground => {
                    if b == 0x1b {
                        self.state = State::Esc;
                    }
                }
                State::Esc => match b {
                    b']' => self.begin_body(),
                    0x1b => {}
                    _ => self.state = State::Ground,
                },
                State::Body => match b {
                    0x07 => self.finish(out),
                    0x1b => self.state = State::BodyEsc,
                    0x18 | 0x1a => self.abort(),
                    _ => self.push(b),
                },
                State::BodyEsc => match b {
                    b'\\' => self.finish(out),
                    // xterm: an unconsumed non-ST ESC aborts the string and starts a new sequence.
                    b']' => self.begin_body(),
                    _ => self.abort(),
                },
            }
        }
    }

    fn begin_body(&mut self) {
        self.body.clear();
        self.overflow = false;
        self.state = State::Body;
    }

    fn abort(&mut self) {
        self.body.clear();
        self.state = State::Ground;
    }

    fn push(&mut self, b: u8) {
        if self.body.len() >= MAX_BODY {
            self.overflow = true;
        } else {
            self.body.push(b);
        }
    }

    fn finish(&mut self, out: &mut Vec<OscEvent>) {
        self.state = State::Ground;
        let body = std::mem::take(&mut self.body);
        if self.overflow {
            return;
        }
        if let Some(ev) = classify(&body) {
            out.push(ev);
        }
    }
}

fn classify(body: &[u8]) -> Option<OscEvent> {
    let semi = body.iter().position(|&b| b == b';').unwrap_or(body.len());
    let (code, rest) = (&body[..semi], body.get(semi + 1..).unwrap_or(&[]));
    match code {
        b"0" | b"1" | b"2" => Some(OscEvent::Title(bounded_title(rest))),
        b"7" => parse_file_uri(rest).map(OscEvent::Cwd),
        b"9999" => Some(OscEvent::AgentStatus(rest.to_vec())),
        b"7501" => Some(OscEvent::ProgramStatus(rest.to_vec())),
        b"133" if rest.first() == Some(&b'A') => Some(OscEvent::PromptStart),
        _ => None,
    }
}

/// Keep the trailing chars: status words sit at the end of long titles.
fn bounded_title(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    let n = s.chars().count();
    if n <= MAX_TITLE_CHARS {
        return s.into_owned();
    }
    s.chars().skip(n - MAX_TITLE_CHARS).collect()
}

fn parse_file_uri(raw: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(raw).ok()?;
    let rest = s
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("file://"))
        .map(|_| &s[7..])?;
    let path = &rest[rest.find('/')?..];
    if path.contains('\0') {
        return None;
    }
    let mut out = percent_decode(path)?;
    // `/C:/Users` -> `C:/Users`
    let b = out.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        out.remove(0);
    }
    Some(out)
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok());
            match hex {
                Some(v) => {
                    out.push(v);
                    i += 3;
                    continue;
                }
                // Lone `%` (nushell) is literal.
                None => out.push(b'%'),
            }
        } else {
            out.push(b[i]);
        }
        i += 1;
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan_all(chunks: &[&[u8]]) -> Vec<OscEvent> {
        let mut s = OscScanner::new();
        let mut out = Vec::new();
        for c in chunks {
            s.scan(c, &mut out);
        }
        out
    }

    #[test]
    fn extracts_title_cwd_status_across_split_chunks() {
        let ev = scan_all(&[
            b"x\x1b]0;my ti",
            b"tle\x07\x1b]7;file://host/Users/a%20b",
            b"/c\x1b\\\x1b]9999;{\"s\":1}\x07\x1b]7501;state=working\x07\x1b]133;A\x07\x1b",
            b"]2;t2\x1b\\",
        ]);
        assert_eq!(
            ev,
            vec![
                OscEvent::Title("my title".into()),
                OscEvent::Cwd("/Users/a b/c".into()),
                OscEvent::AgentStatus(b"{\"s\":1}".to_vec()),
                OscEvent::ProgramStatus(b"state=working".to_vec()),
                OscEvent::PromptStart,
                OscEvent::Title("t2".into()),
            ]
        );
    }

    #[test]
    fn cancelled_and_oversized_sequences_are_dropped() {
        let big = vec![b'a'; MAX_BODY + 10];
        let ev = scan_all(&[
            b"\x1b]0;abc\x18ok",
            b"\x1b]9999;",
            &big,
            b"\x07\x1b]0;z\x07",
        ]);
        assert_eq!(ev, vec![OscEvent::Title("z".into())]);
    }
}
