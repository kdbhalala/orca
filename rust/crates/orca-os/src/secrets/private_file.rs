use super::{Error, Secret};
use rustix::{
    fs::{AtFlags, FlockOperation, Mode, OFlags, flock, openat, renameat, unlinkat},
    io::Errno,
    process::geteuid,
};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::Path,
};

pub(super) struct PrivateFile<'a> {
    dir: File,
    saving: bool,
    name: &'a std::ffi::OsStr,
}
const FLAGS: OFlags = OFlags::NOFOLLOW
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);
impl<'a> PrivateFile<'a> {
    pub fn open(path: &'a Path, create: bool) -> Result<Option<Self>, Error> {
        let parent = path.parent().ok_or(Error::File)?;
        let name = path.file_name().ok_or(Error::File)?;
        if create {
            match std::fs::DirBuilder::new().mode(0o700).create(parent) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                _ => return Err(Error::File),
            }
        }
        let dir = match rustix::fs::open(
            parent,
            FLAGS | OFlags::DIRECTORY | OFlags::RDONLY,
            Mode::empty(),
        ) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) if !create => return Ok(None),
            _ => return Err(Error::File),
        };
        harden(&dir, true, create)?;
        if create {
            flock(&dir, FlockOperation::LockExclusive).map_err(|_| Error::File)?;
        }
        Ok(Some(Self {
            dir,
            name,
            saving: create,
        }))
    }

    pub fn read(&self, limit: usize) -> Result<Option<Secret>, Error> {
        let mut file = match openat(&self.dir, self.name, FLAGS | OFlags::RDONLY, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) => return Ok(None),
            _ => return Err(Error::File),
        };
        harden(&file, false, self.saving)?;
        let len = file.metadata().map_err(|_| Error::File)?.len();
        if len == 0 || len > limit as u64 {
            return Err(Error::File);
        }
        let mut bytes = Secret::new(vec![0; len as usize]);
        file.read_exact(&mut bytes.0).map_err(|_| Error::File)?;
        if file.read(&mut [0]).map_err(|_| Error::File)? != 0 {
            return Err(Error::File);
        }
        Ok(Some(bytes))
    }

    pub fn publish(&self, old: Option<&Secret>, data: &Secret, limit: usize) -> Result<(), Error> {
        let mut id = [0; 16];
        getrandom::fill(&mut id).map_err(|_| Error::File)?;
        let tmp = format!(".orca-{:032x}", u128::from_le_bytes(id));
        let mut f = File::from(
            openat(
                &self.dir,
                tmp.as_str(),
                FLAGS | OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY,
                Mode::from_raw_mode(0o600),
            )
            .map_err(|_| Error::File)?,
        );
        let result = (|| {
            harden(&f, false, true)?;
            f.write_all(data.expose())
                .and_then(|_| f.sync_all())
                .map_err(|_| Error::File)?;
            if self.read(limit)?.as_ref().map(Secret::expose) != old.map(Secret::expose) {
                return Err(Error::File);
            }
            let staged = rustix::fs::statat(&self.dir, tmp.as_str(), AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|_| Error::File)?;
            if staged.st_ino != f.metadata().map_err(|_| Error::File)?.ino() {
                return Err(Error::File);
            }
            renameat(&self.dir, tmp.as_str(), &self.dir, self.name).map_err(|_| Error::File)?;
            self.dir.sync_all().map_err(|_| Error::File)
        })();
        if result.is_err() {
            let _ = unlinkat(&self.dir, tmp.as_str(), AtFlags::empty());
        }
        result
    }
}
fn harden(file: &File, directory: bool, saving: bool) -> Result<(), Error> {
    let meta = file.metadata().map_err(|_| Error::File)?;
    if meta.uid() != geteuid().as_raw()
        || (directory && !meta.is_dir())
        || (!directory && (!meta.is_file() || meta.nlink() != 1))
    {
        return Err(Error::File);
    }
    let mode = if directory { 0o700 } else { 0o600 };
    if meta.mode() & 0o7777 == mode {
        return Ok(());
    }
    match rustix::fs::fchmod(file, Mode::from_raw_mode(mode as _)) {
        Ok(()) => Ok(()),
        Err(Errno::PERM | Errno::ACCESS | Errno::ROFS) if !saving => Ok(()),
        Err(_) => Err(Error::File),
    }
}
