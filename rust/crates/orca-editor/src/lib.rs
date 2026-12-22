use std::{
    io::{self, Write},
    path::Path,
};

pub use orca_ui::buffer::Buffer;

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
        impl markdown::Resources for Slow {}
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
mod language;
pub mod syntax;
pub use language::file_key;
mod view;
pub use view::{Editor, Storage, text_run};
pub mod markdown;
pub mod picture;
pub use view::{Choice, ConflictFiles, OpenConflict};
