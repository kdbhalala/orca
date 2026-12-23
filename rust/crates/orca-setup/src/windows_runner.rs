//! `buildWindowsRunnerScript`: a `cmd` batch file that stops at the first failing line.

const MSYS_RESTORE: &str = "if not defined ORCA_MSYS_RESTORE goto :orca_msys_restored\r\n\
set \"MSYS_NO_PATHCONV=%ORCA_ORIG_MSYS_NO_PATHCONV%\"\r\n\
set \"MSYS2_ARG_CONV_EXCL=%ORCA_ORIG_MSYS2_ARG_CONV_EXCL%\"\r\n\
set \"ORCA_MSYS_RESTORE=\"\r\n\
set \"ORCA_ORIG_MSYS_NO_PATHCONV=\"\r\n\
set \"ORCA_ORIG_MSYS2_ARG_CONV_EXCL=\"\r\n\
:orca_msys_restored\r\n";

const SHEBANG_REFUSAL: &str = "echo Orca setup: this script starts with a \"#!\" interpreter line, so it needs a POSIX shell. 1>&2\r\n\
echo Orca setup: this worktree runs setup through cmd.exe, which cannot execute it. 1>&2\r\n\
echo Orca setup: set the Windows terminal shell to Git Bash, or rewrite the script in cmd syntax. 1>&2\r\n\
exit /b 1\r\n";

// cmd reads batch lines in the console code page; a non-ASCII script is read as UTF-8.
const UTF8_ENTRY: &str = "for /f \"tokens=2 delims=:.\" %%c in ('chcp') do set /a orca_code_page=%%c\r\n\
if defined orca_code_page chcp 65001 >nul\r\n";

// `if errorlevel N` means >= N, so a negative crash code needs its own test.
const CHECK: &str = "if errorlevel 1 (exit /b) else if not errorlevel 0 exit /b";

#[derive(Clone, Copy, Default)]
struct State {
    depth: i32,
    in_for_set: bool,
}

struct Line {
    text: String,
    state: State,
    comment: bool,
    opens_block: bool,
}

pub(crate) fn build(script: &str) -> String {
    let header =
        format!("@echo off\r\nsetlocal EnableExtensions DisableDelayedExpansion\r\n{MSYS_RESTORE}");
    let mut out = if script.is_ascii() {
        format!("{header}call :orca_setup_script\r\nexit /b %errorlevel%\r\n:orca_setup_script\r\n")
    } else {
        format!(
            "{header}{UTF8_ENTRY}call :orca_setup_script\r\nchcp %orca_code_page% >nul & exit /b %errorlevel%\r\n:orca_setup_script\r\n"
        )
    };
    let mut state = State::default();
    let mut pending = String::new();
    for (index, raw) in script.split('\n').enumerate() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if index == 0 && raw.trim_start().starts_with("#!") {
            return format!("{header}{SHEBANG_REFUSAL}");
        }
        // cmd joins a line ending in ^ with the next; a rem line does not continue.
        let segment = if pending.is_empty() {
            raw.trim_start()
        } else {
            raw
        };
        let command = format!("{pending}{segment}");
        let continues = if pending.is_empty() {
            continues_from(segment, 0) && (state.in_for_set || !starts_with_rem(segment))
        } else {
            segment.is_empty() || continues_from(segment, 1)
        };
        if continues {
            pending = command;
            continue;
        }
        pending.clear();
        let emitted = command.trim_end();
        // A ^ before a trailing blank escapes it and ends the line; both are dropped.
        let line = if emitted != command && continues_from(emitted, 0) {
            emitted[..emitted.len() - 1].trim_end()
        } else {
            emitted
        };
        state = push_line(&mut out, line, state);
    }
    // A ^ on the last line continues into nothing, so cmd drops it.
    if !pending.is_empty() {
        push_line(&mut out, pending[..pending.len() - 1].trim_end(), state);
    }
    out
}

fn push_line(out: &mut String, command: &str, state: State) -> State {
    if command.is_empty() {
        out.push_str("\r\n");
        return state;
    }
    let line = call_each(command, state);
    out.push_str(&line.text);
    out.push_str("\r\n");
    if !(line.comment || line.opens_block || line.state.in_for_set) {
        out.push_str(CHECK);
        out.push_str("\r\n");
    }
    line.state
}

/// `call` returns from batch shims but cannot run `if`, `for`, `rem`, labels or blocks, so each
/// command those statements run is called instead of the whole line.
fn call_each(line: &str, state: State) -> Line {
    let b = line.as_bytes();
    let State {
        mut depth,
        mut in_for_set,
    } = state;
    let (mut text, mut copied, mut i) = (String::new(), 0, 0);
    let (mut at_start, mut opens_block, mut reached, mut comment) = (true, false, false, false);
    while i < b.len() {
        if in_for_set {
            let end = scan(b, i, b")");
            if end == b.len() {
                break;
            }
            in_for_set = false;
            match for_do_end(b, end) {
                Some(next) => i = next,
                None => break,
            }
            continue;
        }
        if !at_start {
            // ) ends a command only inside a block.
            i = scan(b, i, if depth > 0 { b")&|" } else { b"&|" });
            if i == b.len() {
                continue;
            }
            let next = if b[i] == b')' {
                depth -= 1;
                keyword_end(b, skip_blanks(b, i + 1), "else")
            } else {
                separator_end(b, i)
            };
            at_start = next.is_some();
            i = next.unwrap_or(i + 1);
            continue;
        }
        let c = b[i];
        if b" \t@(".contains(&c) {
            if c == b'(' {
                depth += 1;
                opens_block = true;
            }
            i += 1;
            continue;
        }
        let (word, word_end) = first_word(b, i);
        if c == b':' || word == "rem" {
            comment = !reached;
            break;
        }
        opens_block = false;
        reached = true;
        if word == "for" {
            let set = scan(b, word_end, b"(");
            if set == b.len() {
                break;
            }
            in_for_set = true;
            i = set + 1;
            continue;
        }
        if word == "if"
            && let Some(end) = if_end(b, word_end)
        {
            i = end;
            continue;
        }
        at_start = false;
        // CALL re-expands paths. A blank is required since `cd\d` can be a batch file.
        let rest = line[i..].to_ascii_lowercase();
        let builtin = ["cd", "chdir", "pushd", "set"].iter().any(|k| {
            rest.strip_prefix(k)
                .is_some_and(|r| r.starts_with([' ', '\t']))
        });
        if c != b')' && !builtin && !matches!(word.as_str(), "call" | "goto" | "if") {
            text.push_str(&line[copied..i]);
            text.push_str("call ");
            copied = i;
        }
    }
    text.push_str(&line[copied..]);
    Line {
        text,
        state: State { depth, in_for_set },
        comment,
        opens_block,
    }
}

fn first_word(b: &[u8], i: usize) -> (String, usize) {
    let start = if b.get(i) == Some(&b'^') { i + 1 } else { i };
    let end = scan(b, start, b" \t&|<>()\"^:/");
    let word = b.get(start..end).unwrap_or_default();
    (String::from_utf8_lossy(word).to_lowercase(), end)
}

/// End of a `&`, `&&` or `||` that starts a new command; `None` for a pipe or a `>&` redirect.
fn separator_end(b: &[u8], i: usize) -> Option<usize> {
    let next = b.get(i + 1);
    if b[i] == b'|' {
        return (next == Some(&b'|')).then_some(i + 2);
    }
    if i > 0 && matches!(b[i - 1], b'>' | b'<') {
        return None;
    }
    Some(if next == Some(&b'&') { i + 2 } else { i + 1 })
}

fn starts_with_rem(line: &str) -> bool {
    let b = line.as_bytes();
    let start = b.iter().take_while(|c| b" \t@(".contains(c)).count();
    first_word(b, start).0 == "rem"
}

fn if_end(b: &[u8], from: usize) -> Option<usize> {
    const ARGUMENT: &[u8] = b" \t,;=";
    let (mut token, mut end) = cmd_token(b, from, ARGUMENT);
    if token == "/i" {
        (token, end) = cmd_token(b, end, ARGUMENT);
    }
    if token == "not" {
        (token, end) = cmd_token(b, end, ARGUMENT);
    }
    if token.is_empty() {
        return None;
    }
    if !["exist", "defined", "errorlevel", "cmdextversion"].contains(&token.as_str()) {
        let (operator, next) = cmd_token(b, end, b" \t,;");
        if operator.len() > 2 && operator.starts_with("==") {
            return Some(next);
        }
        if !["==", "equ", "neq", "lss", "leq", "gtr", "geq"].contains(&operator.as_str()) {
            return None;
        }
        end = next;
    }
    let (right, end) = cmd_token(b, end, ARGUMENT);
    (!right.is_empty()).then_some(end)
}

fn for_do_end(b: &[u8], set_end: usize) -> Option<usize> {
    keyword_end(b, skip_blanks(b, set_end + 1), "do")
        .filter(|&e| matches!(b.get(e), Some(b' ' | b'\t')))
}

fn cmd_token(b: &[u8], from: usize, separators: &[u8]) -> (String, usize) {
    let mut start = from;
    while start < b.len() && separators.contains(&b[start]) {
        start += 1;
    }
    let mut terminators = separators.to_vec();
    terminators.extend_from_slice(b"&|<>()");
    let end = scan(b, start, &terminators);
    let token = b.get(start..end).unwrap_or_default();
    (String::from_utf8_lossy(token).to_lowercase(), end)
}

fn scan(b: &[u8], from: usize, terminators: &[u8]) -> usize {
    walk(b, from, terminators).min(b.len())
}

fn continues_from(line: &str, from: usize) -> bool {
    line.ends_with('^') && walk(line.as_bytes(), from, b"") > line.len()
}

/// Steps over quoted text and `^` escapes. A `^` on the last byte steps one past the end.
fn walk(b: &[u8], from: usize, terminators: &[u8]) -> usize {
    let mut i = from;
    while i < b.len() && !terminators.contains(&b[i]) {
        if b[i] == b'"' {
            i = b[i + 1..]
                .iter()
                .position(|&c| c == b'"')
                .map_or(b.len(), |p| i + 1 + p + 1);
        } else {
            i += if b[i] == b'^' { 2 } else { 1 };
        }
    }
    i
}

fn skip_blanks(b: &[u8], mut i: usize) -> usize {
    while matches!(b.get(i), Some(b' ' | b'\t')) {
        i += 1;
    }
    i
}

fn keyword_end(b: &[u8], from: usize, keyword: &str) -> Option<usize> {
    let end = from + keyword.len();
    let found = b.get(from..end)?;
    if !found.eq_ignore_ascii_case(keyword.as_bytes()) {
        return None;
    }
    (end == b.len() || b" \t(".contains(&b[end])).then_some(end)
}
