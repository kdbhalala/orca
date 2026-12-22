use ropey::Rope;
use std::{
    io::{self, Write},
    ops::Range,
    path::Path,
};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone)]
struct State {
    text: Rope,
    selections: Vec<Range<usize>>,
    revision: u64,
}
pub struct Buffer {
    state: State,
    undo: Vec<State>,
    redo: Vec<State>,
    next: u64,
    grouping: bool,
    bom: bool,
    newline: &'static str,
    saved: State,
}
impl Buffer {
    pub fn load(bytes: &[u8]) -> io::Result<Self> {
        let bom = bytes.starts_with(b"\xef\xbb\xbf");
        let s = std::str::from_utf8(&bytes[usize::from(bom) * 3..]).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "Cannot edit non-UTF-8 files")
        })?;
        if s.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Cannot edit binary files",
            ));
        }
        let newline = if s.split_once('\n').is_some_and(|(a, _)| a.ends_with('\r')) {
            "\r\n"
        } else {
            "\n"
        };
        let state = State {
            text: Rope::from_str(s),
            selections: std::iter::once(0..0).collect(),
            revision: 0,
        };
        Ok(Self {
            saved: state.clone(),
            state,
            undo: vec![],
            redo: vec![],
            next: 0,
            grouping: false,
            bom,
            newline,
        })
    }
    pub fn text(&self) -> &Rope {
        &self.state.text
    }
    pub fn dirty(&self) -> bool {
        self.saved.revision != self.state.revision
    }
    pub fn select(&mut self, mut ranges: Vec<Range<usize>>) {
        ranges.sort_by_key(|r| r.start);
        let mut out: Vec<Range<usize>> = vec![];
        for r in ranges {
            if r.start > r.end || r.end > self.text().len_chars() {
                return;
            }
            if let Some(last) = out.last_mut()
                && (r.start < last.end || r.start == last.start)
            {
                last.end = last.end.max(r.end)
            } else {
                out.push(r)
            }
        }
        if !out.is_empty() {
            self.grouping = false;
            self.state.selections = out;
        }
    }
    pub fn insert(&mut self, s: &str, group: bool) {
        if s.is_empty() && self.state.selections.iter().all(Range::is_empty) {
            return;
        }
        let s = s.replace("\r\n", "\n").replace('\n', self.newline);
        if !group || !self.grouping {
            self.undo.push(self.state.clone())
        }
        self.grouping = group;
        self.redo.clear();
        self.next += 1;
        self.state.revision = self.next;
        let mut offset = 0isize;
        for r in &mut self.state.selections {
            let start = r.start.saturating_add_signed(offset);
            self.state.text.remove(start..start + r.len());
            self.state.text.insert(start, &s);
            let end = start + s.chars().count();
            offset = end as isize - r.end as isize;
            *r = end..end;
        }
    }
    pub fn undo(&mut self) {
        self.grouping = false;
        if let Some(s) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.state, s))
        }
    }
    pub fn redo(&mut self) {
        self.grouping = false;
        if let Some(s) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.state, s))
        }
    }
    pub fn step(&self, pos: usize, right: bool) -> usize {
        let rope = self.text();
        let pos = pos.min(rope.len_chars());
        if (!right && pos == 0) || (right && pos == rope.len_chars()) {
            return pos;
        }
        let line = rope.char_to_line(if right { pos } else { pos - 1 });
        let start = rope.line_to_char(line);
        let s = rope.line(line).to_string();
        let i = rope.char_to_byte(pos) - rope.char_to_byte(start);
        if right {
            pos + s[i..]
                .graphemes(true)
                .next()
                .map_or(0, |g| g.chars().count())
        } else {
            pos - s[..i]
                .graphemes(true)
                .next_back()
                .map_or(0, |g| g.chars().count())
        }
    }
    fn encode(&self, state: &State) -> Vec<u8> {
        let mut out = Vec::with_capacity(state.text.len_bytes() + 3);
        if self.bom {
            out.extend_from_slice(b"\xef\xbb\xbf")
        }
        for c in state.text.chunks() {
            out.extend_from_slice(c.as_bytes())
        }
        out
    }
    pub fn bytes(&self) -> Vec<u8> {
        self.encode(&self.state)
    }
    pub fn original(&self) -> Vec<u8> {
        self.encode(&self.saved)
    }
    fn begin_save(&mut self) -> State {
        self.grouping = false;
        self.state.clone()
    }
}
pub fn save(path: &Path, expected: &[u8], data: &[u8]) -> io::Result<bool> {
    let dest = path.canonicalize()?;
    let mut tmp =
        tempfile::NamedTempFile::new_in(dest.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    tmp.write_all(data)?;
    tmp.as_file()
        .set_permissions(dest.metadata()?.permissions())?;
    tmp.as_file().sync_all()?;
    if path.canonicalize()? != dest || std::fs::read(&dest)? != expected {
        return Ok(false);
    }
    tmp.persist(dest)?;
    Ok(true)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip() {
        let data = b"\xef\xbb\xbfline\r\nlast";
        let mut b = Buffer::load(data).unwrap();
        assert_eq!(b.bytes(), data);
        b.select(vec![0..0, 6..6]);
        b.insert("X", true);
        b.insert("Y", true);
        assert_eq!(b.bytes(), b"\xef\xbb\xbfXYline\r\nXYlast");
        b.undo();
        assert_eq!(b.bytes(), data);
        b.redo();
        assert_eq!(b.bytes(), b"\xef\xbb\xbfXYline\r\nXYlast");
        assert!(Buffer::load(b"\xff").is_err());
        assert!(Buffer::load(b"a\0").is_err());
    }
    #[test]
    fn grapheme_and_crlf_are_indivisible() {
        let mut b = Buffer::load("a\u{301}\r\n👩‍💻".as_bytes()).unwrap();
        assert_eq!(b.step(0, true), 2);
        assert_eq!(b.step(4, false), 2);
        assert_eq!(b.step(7, false), 4);
        b.select(std::iter::once(7..7).collect());
        b.insert("\nend", false);
        assert_eq!(b.bytes(), "a\u{301}\r\n👩‍💻\r\nend".as_bytes());
    }
    #[test]
    fn conflict() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("doc");
        std::fs::write(&p, "external").unwrap();
        assert!(!save(&p, b"old", b"ours").unwrap());
        assert_eq!(std::fs::read(p).unwrap(), b"external");
    }
    #[test]
    fn edits_during_save() {
        use std::sync::Mutex;
        struct Slow(Mutex<Vec<u8>>, std::sync::Barrier);
        impl Storage for Slow {
            fn read(&self) -> Result<Vec<u8>, String> {
                Ok(self.0.lock().unwrap().clone())
            }
            fn save(&self, expected: &[u8], bytes: &[u8]) -> Result<bool, String> {
                if expected.is_empty() {
                    self.1.wait();
                }
                let mut disk = self.0.lock().unwrap();
                assert_eq!(*disk, expected);
                *disk = bytes.to_vec();
                Ok(true)
            }
        }
        let disk = Slow(Mutex::default(), std::sync::Barrier::new(2));
        let mut b = Buffer::load(b"").unwrap();
        b.insert("one", true);
        let snapshot = b.begin_save();
        let bytes = b.encode(&snapshot);
        std::thread::scope(|scope| {
            let task = scope.spawn(|| disk.save(b"", &bytes));
            b.insert(" two", true);
            disk.1.wait();
            assert!(task.join().unwrap().unwrap());
            b.saved = snapshot;
        });
        assert!(b.dirty());
        assert_eq!(b.bytes(), b"one two");
        assert!(disk.save(&b.original(), &b.bytes()).unwrap());
        assert_eq!(disk.read().unwrap(), b"one two");
    }
    #[cfg(unix)]
    #[test]
    fn preserve_link() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("doc");
        let l = dir.path().join("link");
        std::fs::write(&p, "old").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o750)).unwrap();
        symlink(&p, &l).unwrap();
        assert!(save(&l, b"old", b"ours").unwrap());
        assert!(l.is_symlink());
        assert_eq!(p.metadata().unwrap().permissions().mode() & 0o777, 0o750);
    }
}
pub mod syntax;
mod view;
pub use view::{Editor, Storage};
