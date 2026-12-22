use std::{
    io::{self, Read},
    path::Path,
};
pub trait Probe {
    fn read_byte(&self, path: &Path) -> io::Result<()>;
}
struct Database;
impl Probe for Database {
    fn read_byte(&self, path: &Path) -> io::Result<()> {
        std::fs::File::open(path)?.read_exact(&mut [0])
    }
}
pub fn status() -> &'static str {
    if !cfg!(target_os = "macos") {
        return "unsupported";
    }
    if crate::desktop::DesktopPermit::acquire().is_none() {
        return "unknown";
    }
    probe(
        &Database,
        directories::BaseDirs::new().as_ref().map(|d| d.home_dir()),
    )
}
pub fn probe(reader: &dyn Probe, home: Option<&Path>) -> &'static str {
    let system = Path::new("/Library/Application Support/com.apple.TCC/TCC.db");
    if let Some(home) = home.filter(|h| h.is_absolute() && h.parent().is_some()) {
        match reader.read_byte(&home.join("Library/Application Support/com.apple.TCC/TCC.db")) {
            Ok(()) => return "granted",
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return "denied",
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) => {}
            Err(_) => return "unknown",
        }
    }
    match reader.read_byte(system) {
        Ok(()) => "granted",
        Err(e) if e.raw_os_error() == Some(1) => "denied",
        Err(_) => "unknown",
    }
}
#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    struct Fake(i32);
    impl Probe for Fake {
        fn read_byte(&self, _: &Path) -> io::Result<()> {
            Err(io::Error::from_raw_os_error(self.0))
        }
    }
    #[test]
    fn system_file_ownership_does_not_imply_denial() {
        assert_eq!(probe(&Fake(13), None), "unknown");
        assert_eq!(probe(&Fake(13), Some(Path::new("/fake"))), "denied");
        assert_eq!(probe(&Fake(1), None), "denied");
    }
}
