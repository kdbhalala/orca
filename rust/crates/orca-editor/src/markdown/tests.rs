use super::{Kind, Target, parse, target};
use std::path::{Path, PathBuf};

#[test]
fn link_schemes_and_paths() {
    let resolve = |url| target(Path::new("/w/docs"), Path::new("/w"), url);
    for refused in [
        "javascript:alert(1)",
        "JavaScript:alert(1)",
        "file:///etc/passwd",
        "data:text/html,x",
        "vscode://open",
        "//host/share",
        "%2F%2Fhost%2Fshare",
        "/%2Fhost/share",
        "%2F%2Fhost%5Cshare",
        "C:%5Ctest",
        "..\\secret",
        "a%00b",
    ] {
        assert_eq!(resolve(refused), None, "{refused}");
    }
    assert_eq!(
        resolve("../a%20b.md#My-Part"),
        Some(Target::File(
            PathBuf::from("/w/a b.md"),
            Some("my-part".into())
        ))
    );
    for (url, path) in [
        ("../../etc/passwd", "/etc/passwd"),
        ("..%2F..%2Fetc%2Fpasswd", "/etc/passwd"),
        ("/etc/passwd", "/etc/passwd"),
    ] {
        assert_eq!(resolve(url), Some(Target::Outside(path.into())), "{url}");
    }
    assert_eq!(resolve("#Intro"), Some(Target::Anchor("intro".into())));
    assert_eq!(
        resolve("mailto:a@b"),
        Some(Target::External("mailto:a@b".into()))
    );
}

#[test]
fn html_is_text() {
    let blocks = parse("<script>alert(1)</script>\n\na <img src=x onerror=y> b\n<!-- hidden -->");
    assert_eq!(blocks[0].text, "<script>alert(1)</script>");
    assert_eq!(blocks[1].text, "a <img src=x onerror=y> b");
    assert!(
        blocks
            .iter()
            .all(|b| b.links.is_empty() && b.images.is_empty())
    );
    assert_eq!(blocks.len(), 2);
}

#[test]
fn deep_nesting_and_long_text_stay_bounded() {
    let deep = parse(&("> ".repeat(10_000) + "end"));
    assert_eq!((deep[0].text.as_str(), deep[0].quotes.len()), ("end", 8));
    let list: String = (0..2000).map(|i| "  ".repeat(i) + "- x\n").collect();
    assert!(parse(&list).iter().all(|b| b.indent <= 8));
    let long = parse(&"é".repeat(500_000));
    assert!(long.iter().all(|b| b.text.len() <= 2000));
    assert_eq!(long.iter().map(|b| b.text.len()).sum::<usize>(), 1_000_000);
    let code = parse(&format!("```rs\n{}```", "let a = 1;\n".repeat(100)));
    assert_eq!(code.len(), 3);
    assert!(code.iter().all(|b| b.kind == Kind::Code));
    assert_eq!(
        (code[0].first, code[0].last, code[2].last),
        (true, false, true)
    );
}

#[test]
fn images_of_a_paragraph_share_a_block() {
    let blocks = parse("[![one](a.png)](x.md)\n![two](b.png) tail\n\n![three](c.png)");
    let rows: Vec<_> = blocks
        .iter()
        .map(|b| {
            let images = b.images.iter().map(|i| (i.url.as_str(), i.link.as_deref()));
            (b.text.as_str(), images.collect::<Vec<_>>())
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("one two", vec![("a.png", Some("x.md")), ("b.png", None)]),
            (" tail", vec![]),
            ("three", vec![("c.png", None)]),
        ]
    );
}

#[test]
fn only_lists_without_blank_lines_are_tight() {
    let tight = |text| parse(text).iter().map(|b| b.tight).collect::<Vec<_>>();
    assert_eq!(tight("Intro\n\n- a\n- b"), [false, true, true]);
    assert_eq!(tight("- a\n\n- b"), [false, false]);
}

#[test]
fn ranges_stay_inside_their_block() {
    for text in [
        "![foo\n](a.png)",
        "![foo&#10;](a.png)",
        "![&#10;](a.png) ![&#10;](b.png)",
        "| a |\n|---|\n| &#10; |",
        "| a | b |\n|---|---|\n| [x](y) | **z**&#10; |",
    ] {
        for block in parse(text) {
            let ranges = (block.images.iter().map(|i| &i.alt))
                .chain(&block.cells)
                .chain(block.spans.iter().map(|s| &s.0))
                .chain(block.links.iter().map(|l| &l.0));
            for range in ranges {
                assert!(block.text.get(range.clone()).is_some(), "{text:?}");
            }
        }
    }
}

#[test]
fn growing_text_parsed_in_parts_equals_one_parse() {
    let source = "# Title\n\nOne **two**.\n\n```rust\nfn a() {}\n\nfn b() {}\n```\n\nAfter\n\n- x\n\n- y\n\nEnd.\n";
    let mut stable = 0;
    let mut blocks = Vec::new();
    for end in (1..=source.len()).filter(|i| source.is_char_boundary(*i)) {
        let next = stable + super::settled(&source[stable..end]);
        blocks.extend(super::parse(&source[stable..next]));
        stable = next;
    }
    assert!(stable > source.len() / 2);
    blocks.extend(super::parse(&source[stable..]));
    assert_eq!(blocks, super::parse(source));
}
