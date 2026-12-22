//! Byte-level OSC scanner for the sequences Orca reads outside the grid:
//! title (0/1/2), cwd (7), agent status (9999), program status (7501),
//! prompt and command marks (133;A/C/D), shell ready (777).
//! Mirrors `terminal-osc-cwd-title-scanner.ts`, `agent-status-osc.ts`, `program-status/osc-scanner.ts`.

const MAX_BODY: usize = 64 * 1024;
const MAX_TITLE_CHARS: usize = 1024;
const MAX_MARKED_ROW: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OscEvent {
    Title(String),
    /// Decoded path from a local OSC 7 `file://` URI; other hosts' folders are dropped here.
    Cwd(String),
    /// Raw body after `9999;` (parsed by the agent-status layer).
    AgentStatus(Vec<u8>),
    /// Raw body after `7501;`.
    ProgramStatus(Vec<u8>),
    PromptStart,
    CommandStart,
    /// `None` when the shell reported no usable exit code.
    CommandFinished(Option<i32>),
    /// The shell's line editor accepts input.
    ShellReady,
    /// Full terminal reset (`ESC c`, RIS).
    FullReset,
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
    /// Last two OSC 133 marks with no output between them; 0 is none.
    marks: [u8; 2],
    /// Bytes since the last mark, counted only while `marks` is set.
    span: usize,
}

impl Default for OscScanner {
    fn default() -> Self {
        Self {
            state: State::Ground,
            body: Vec::new(),
            overflow: false,
            marks: [0; 2],
            span: 0,
        }
    }
}

impl OscScanner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn scan(&mut self, data: &[u8], out: &mut Vec<OscEvent>) {
        let mut i = 0;
        let len = data.len();
        while i < len {
            if self.state == State::Ground && self.marks == [0; 2] {
                match memchr::memchr(0x1b, &data[i..]) {
                    Some(rel) => {
                        self.state = State::Esc;
                        i += rel + 1;
                    }
                    None => break,
                }
                continue;
            }
            let b = data[i];
            i += 1;
            match self.state {
                State::Ground => {
                    if b == 0x1b {
                        self.state = State::Esc;
                    } else {
                        self.note_output(b);
                    }
                }
                State::Esc => match b {
                    b']' => self.begin_body(),
                    b'c' => {
                        self.state = State::Ground;
                        self.marks = [0; 2];
                        out.push(OscEvent::FullReset);
                    }
                    0x1b => {}
                    _ => {
                        self.state = State::Ground;
                        self.note_output(b);
                    }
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
        self.marks = [0; 2];
        self.state = State::Ground;
    }

    /// Output separates marks, except one row inside an app's open `A B` zone.
    fn note_output(&mut self, b: u8) {
        if self.marks == [0; 2] {
            return;
        }
        self.span += 1;
        if self.marks != *b"AB" || matches!(b, b'\r' | b'\n') || self.span > MAX_MARKED_ROW {
            self.marks = [0; 2];
        }
    }

    /// Apps print `A B C D;0` around their own rows; that `D` is no command exit.
    fn command_mark(&mut self, rest: &[u8]) -> Option<OscEvent> {
        let mut parts = rest.split(|&b| b == b';');
        let (kind, code) = (parts.next()?, parts.next());
        let app_zone = kind == b"D" && code == Some(b"0") && self.marks == *b"BC";
        self.marks = [self.marks[1], kind.first().copied().unwrap_or(0)];
        self.span = 0;
        match kind {
            b"A" => Some(OscEvent::PromptStart),
            b"C" => Some(OscEvent::CommandStart),
            b"D" if !app_zone => Some(OscEvent::CommandFinished(
                code.and_then(|c| std::str::from_utf8(c).ok()?.parse().ok()),
            )),
            _ => None,
        }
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
        let event = match body.strip_prefix(b"133;") {
            Some(rest) => self.command_mark(rest),
            None => {
                self.note_output(0);
                classify(&body)
            }
        };
        out.extend(event);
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
        b"777" if rest == b"orca-shell-ready" => Some(OscEvent::ShellReady),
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
    let (host, path) = rest.split_at(rest.find('/')?);
    // Terminal output is untrusted: a remote host must not choose where a local shell starts.
    if !is_local_host(host, own_hostname()) {
        return None;
    }
    let mut out = percent_decode(path)?;
    // `/C:/Users` -> `C:/Users`
    let b = out.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        out.remove(0);
    }
    is_plain_local_path(&out).then_some(out)
}

/// False for UNC, device (`\\?\`, `\\.\`) and NUL paths: opening one can leak Windows credentials.
#[must_use]
pub fn is_plain_local_path(path: &str) -> bool {
    let b = path.as_bytes();
    !(b.len() >= 2 && matches!(b[0], b'/' | b'\\') && matches!(b[1], b'/' | b'\\'))
        && !b.contains(&0)
}

/// `own` must be lowercase.
fn is_local_host(host: &str, own: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if matches!(host.as_str(), "" | "localhost" | "127.0.0.1" | "[::1]") {
        return true;
    }
    let short = own.split('.').next().unwrap_or(own);
    !own.is_empty()
        && (host == own
            || host == short
            || host
                .strip_suffix(".local")
                .is_some_and(|h| h == short || h == own))
}

fn own_hostname() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| read_hostname().to_ascii_lowercase())
}

#[cfg(unix)]
fn read_hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most buf.len() bytes into buf.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return String::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

#[cfg(not(unix))]
fn read_hostname() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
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
            b"tle\x07\x1b]7;file://localhost/Users/a%20b",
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
    fn cwd_is_accepted_only_from_this_machine_and_a_plain_path() {
        let cwd = |uri: String| scan_all(&[format!("\x1b]7;{uri}\x07").as_bytes()]);
        let own = own_hostname();
        for host in ["", "localhost", "LOCALHOST", own, &own.to_ascii_uppercase()] {
            assert_eq!(
                cwd(format!("file://{host}/tmp/a")),
                [OscEvent::Cwd("/tmp/a".into())],
                "{host}"
            );
        }
        assert!(is_local_host("box", "box.corp.example"));
        assert!(is_local_host("Box.local", "box"));
        assert!(!is_local_host("box.evil.example", "box"));
        for uri in [
            "file://remote.invalid/tmp/a",
            "file:////server/share",
            "file:///%2F%2Fserver/share",
            "file:///%5Cserver/share",
            "file://localhost/%5C%3F%5CC:/x",
            "file:///tmp/a%00b",
        ] {
            assert_eq!(cwd(uri.into()), [], "{uri}");
        }
    }

    #[test]
    fn command_marks_ignore_zones_an_app_draws_inside_its_command() {
        let done = |code| OscEvent::CommandFinished(code);
        let run: &[u8] = b"\x1b]133;C\x07out\r\n\x1b]133;D;3\x07\x1b]133;D\x07";
        assert_eq!(
            scan_all(&[run]),
            [OscEvent::CommandStart, done(Some(3)), done(None)]
        );
        let zone: &[u8] = b"\x1b]133;A\x07\x1b]133;B\x07\x1b[1mrow\x1b]133;C\x07\x1b]133;D;0\x07";
        assert_eq!(
            scan_all(&[zone]),
            [OscEvent::PromptStart, OscEvent::CommandStart]
        );
        // A shell's typed line ends with a line break before C.
        let shell: &[u8] = b"\x1b]133;B\x07ls\r\n\x1b]133;C\x07\x1b]133;D;0\x07";
        assert_eq!(scan_all(&[shell]), [OscEvent::CommandStart, done(Some(0))]);
        let split: [&[u8]; 2] = [b"\x1b]777;orca-shell", b"-ready\x07\x1b]777;notify;a;b\x07"];
        assert_eq!(scan_all(&split), [OscEvent::ShellReady]);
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
