//! Byte ranges in one immutable worktree snapshot.
use std::ops::Range;

#[derive(Clone, Copy)]
pub enum Choice {
    Current,
    Incoming,
    Both,
}

#[derive(Debug, Clone)]
pub struct Block<'a> {
    pub range: Range<usize>,
    current: &'a [u8],
    incoming: &'a [u8],
    /// Byte offsets of the lines after the current side and at the separator and end markers.
    marks: [usize; 3],
}

/// What a line inside a block is, for highlighting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Marker,
    Current,
    Base,
    Incoming,
}

impl Block<'_> {
    /// The part of the line that starts at byte `at`, which must lie in `range`.
    pub fn part(&self, at: usize) -> Part {
        let [base, divider, end] = self.marks;
        if at == self.range.start || at == base || at == divider || at == end {
            Part::Marker
        } else if at < base {
            Part::Current
        } else if at < divider {
            Part::Base
        } else {
            Part::Incoming
        }
    }
    pub fn replacement(&self, choice: Choice) -> Vec<u8> {
        match choice {
            Choice::Current => self.current.to_vec(),
            Choice::Incoming => self.incoming.to_vec(),
            Choice::Both => [self.current, self.incoming].concat(),
        }
    }
}

fn marker(line: &[u8], width: usize) -> Option<u8> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let (&first, _) = line.split_first()?;
    if !matches!(first, b'<' | b'|' | b'=' | b'>')
        || !line.get(..width)?.iter().all(|&b| b == first)
    {
        return None;
    }
    match line.get(width) {
        None => Some(first),
        Some(b' ') if first != b'=' => Some(first),
        _ => None,
    }
}

/// Supply the conflict-marker-size attribute from Git, or None for the default.
pub fn blocks(bytes: &[u8], git_width: Option<usize>) -> Vec<Block<'_>> {
    scan(bytes, git_width).0
}

/// The blocks that can be chosen from, and how many start-to-end spans are too ambiguous for that.
pub fn scan(bytes: &[u8], git_width: Option<usize>) -> (Vec<Block<'_>>, usize) {
    let width = git_width.filter(|&n| n > 0).unwrap_or(7);
    let mut result = Vec::new();
    let mut offset = 0;
    let mut open = None;
    let mut base = None;
    let mut divider = None;
    let (mut started, mut spans) = (false, 0);
    for line in bytes.split_inclusive(|&b| b == b'\n') {
        let start = offset;
        offset += line.len();
        let found = marker(line, width);
        started |= found == Some(b'<');
        if started && found == Some(b'>') {
            started = false;
            spans += 1;
        }
        match found {
            None => continue,
            Some(b'<') => {
                open = Some((start, offset));
                base = None;
                divider = None;
            }
            Some(b'|') if base.is_none() && divider.is_none() => base = Some(start),
            Some(b'=') if divider.is_none() => divider = Some((start, offset)),
            Some(b'>') => {
                if let (Some((begin, left)), Some((middle, right))) = (open.take(), divider) {
                    result.push(Block {
                        range: begin..offset,
                        current: &bytes[left..base.unwrap_or(middle)],
                        incoming: &bytes[right..start],
                        marks: [base.unwrap_or(middle), middle, start],
                    });
                }
            }
            _ => open = None,
        }
    }
    let ambiguous = spans - result.len();
    (result, ambiguous)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choose_only_the_selected_bytes() {
        let data = b"prefix\n<<<<<<< HEAD\r\na\r\n||||||| base\r\nx\r\n=======\r\nb\r\n>>>>>>> other\r\ntail";
        for (choice, expected) in [
            (Choice::Current, &b"prefix\na\r\ntail"[..]),
            (Choice::Incoming, b"prefix\nb\r\ntail"),
            (Choice::Both, b"prefix\na\r\nb\r\ntail"),
        ] {
            let mut out = data.to_vec();
            let block = &blocks(data, None)[0];
            out.splice(block.range.clone(), block.replacement(choice));
            assert_eq!(out, expected);
        }
    }

    #[test]
    fn a_second_separator_offers_no_choice_but_is_still_counted() {
        let (blocks, ambiguous) = scan(b"<<<<<<< a\nTitle\n=======\n=======\nb\n>>>>>>> b\n", None);
        assert!(blocks.is_empty());
        assert_eq!(ambiguous, 1);
    }

    #[test]
    fn exact_attribute_width_and_unterminated_end() {
        let bytes = b"<<<<<<<fake\n<<<<<<<< ours\nx\n========\ny\n>>>>>>>> theirs";
        assert!(blocks(bytes, None).is_empty());
        let parsed = blocks(bytes, Some(8));
        assert_eq!(&bytes[parsed[0].range.end..], b"");
        assert_eq!(parsed[0].replacement(Choice::Both), b"x\ny\n");
    }
}
