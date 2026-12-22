use super::Indent;
use crate::buffer::Buffer;

const SPACES: Indent = Indent {
    tabs: false,
    width: 2,
};

/// `|` marks a caret and `[`..`]` a selection.
fn buffer(marked: &str) -> Buffer {
    let mut text = String::new();
    let (mut cursors, mut open) = (Vec::new(), 0);
    for c in marked.chars() {
        let at = text.chars().count();
        match c {
            '|' => cursors.push((at, at)),
            '[' => open = at,
            ']' => cursors.push((open, at)),
            c => text.push(c),
        }
    }
    let mut b = Buffer::new(&text);
    b.select_cursors(cursors);
    b
}

fn shown(b: &Buffer) -> String {
    let mut out: Vec<char> = b.text().chars().collect();
    for (a, h) in b.cursors().into_iter().rev() {
        if a == h {
            out.insert(h, '|');
        } else {
            out.insert(a.max(h), ']');
            out.insert(a.min(h), '[');
        }
    }
    out.into_iter().collect()
}

#[track_caller]
fn check(start: &str, edit: impl FnOnce(&mut Buffer), end: &str) {
    let mut b = buffer(start);
    let before = shown(&b);
    edit(&mut b);
    assert_eq!(shown(&b), end);
    if start != end {
        assert!(b.undo());
        assert_eq!(shown(&b), before, "one undo restores text and carets");
    }
}

#[test]
fn indentation() {
    let enter = Buffer::newline_keeping_indent;
    check("  a|b\n\tc|", enter, "  a\n  |b\n\tc\n\t|");
    check(" | x", enter, " \n | x");
    check("a|\r\nbb|", |b| b.tab(SPACES), "a |\r\nbb  |");
    check("[one\n\ntwo]\nx", |b| b.tab(SPACES), "[  one\n\n  two]\nx");
    check(
        "   a|\n[\tb\n]c",
        |b| b.outdent_lines(SPACES),
        "  a|\n[b\n]c",
    );
    let tabs = Buffer::new("a\n\tb\n\t\tc\n").detect_indent();
    assert!(tabs.tabs);
    assert_eq!(
        Buffer::new("a\n    b\n        c\n").detect_indent(),
        Indent {
            tabs: false,
            width: 4
        }
    );
}

#[test]
fn move_lines_at_file_edges_and_crlf() {
    let up = |b: &mut Buffer| b.move_lines(false);
    let down = |b: &mut Buffer| b.move_lines(true);
    check("a|\r\nb\r\nc|", up, "a|\r\nc|\r\nb");
    check("a|\r\nb\r\nc|", down, "b\r\na|\r\nc|");
    check("x\n[a\nbb\n]c", down, "x\nc\n[a\nbb]");
    check("x\ny|\nz|", up, "y|\nz|\nx");
    check("|a", up, "|a");
    check("a|", down, "a|");
}

#[test]
fn copy_and_delete_lines() {
    check("a|\r\nb|", |b| b.copy_lines(true), "a\r\na|\r\nb\r\nb|");
    check("a|\nb\nc|", |b| b.copy_lines(false), "a|\na\nb\nc|\nc");
    check("aa|\r\nbb\r\ncc|", Buffer::delete_lines, "bb|");
    check("a\nbb|\nc", Buffer::delete_lines, "a\nc|");
    check("a\n[b\nc]", Buffer::delete_lines, "a|");
    check("|", Buffer::delete_lines, "|");
}

#[test]
fn whole_line_copy_and_paste() {
    let mut b = buffer("one|\r\ntwo\r\nth|ree");
    let copied = b.copied_lines();
    assert_eq!(copied, "one\nthree\n");
    check("a\r\nb|", |b| b.paste_lines("x\n"), "a\r\nx\r\nb|");
    b.select_cursors(vec![(0, 0)]);
    b.paste_lines("z\n");
    assert_eq!(shown(&b), "z\r\n|one\r\ntwo\r\nthree");
}

#[test]
fn comments() {
    let line = |b: &mut Buffer| b.toggle_comment("//", "");
    check("  a|\n\n    b|", line, "  // a|\n\n    // b|");
    check("[  x\n    y]", line, "[  // x\n  //   y]");
    check("//é|\r\n  // b|", line, "é|\r\n  b|");
    let css = |b: &mut Buffer| b.toggle_comment("/*", "*/");
    check("a { }|", css, "/* a { }| */");
    let mut b = buffer("  /* é */|");
    css(&mut b);
    assert_eq!(shown(&b), "  é|");
}

#[test]
fn typing_a_word_is_one_undo_step() {
    let mut b = buffer("|\n|");
    for c in ["h", "i", " ", "y", "o"] {
        b.type_text(c);
    }
    assert_eq!(shown(&b), "hi yo|\nhi yo|");
    b.undo();
    assert_eq!(shown(&b), "hi |\nhi |");
    b.undo();
    b.undo();
    assert_eq!(shown(&b), "|\n|");
}

#[test]
fn composing_covers_every_caret_and_undoes_once() {
    let mut b = buffer("a|\nb|");
    b.compose("に");
    b.compose("にほ");
    assert_eq!(shown(&b), "aにほ|\nbにほ|");
    b.commit_compose("日本");
    assert_eq!(shown(&b), "a日本|\nb日本|");
    b.undo();
    assert_eq!(shown(&b), "a|\nb|");
}
