//! One-shot profile bootstrap. Publish only a closed, checked database.
use crate::{
    atomic::{best_effort_sync_dir, ensure_profile_state_authority_marker},
    automation_runs::{clear_automation_runs, try_write_automation_runs},
    backup::list_database_backups,
    documents::now_epoch_ms,
    error::{Error, Result},
    paths::*,
    schema::*,
};
use rusqlite::{Connection, Transaction, params};
use serde::{
    Deserializer,
    de::{MapAccess, Visitor},
};
use serde_json::{json, value::RawValue};
use sha2::{Digest, Sha256};
use std::{
    fmt, fs,
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
};

#[derive(Debug, PartialEq, Eq)]
pub enum ImportOutcome {
    Existing,
    NoSource,
    Imported { source: PathBuf, domains: usize },
}

pub async fn import_legacy_profile(root: &Path, profile_id: &str) -> Result<ImportOutcome> {
    validate_profile_id(profile_id)?;
    let root = root.to_owned();
    let id = profile_id.to_owned();
    tokio::task::spawn_blocking(move || bootstrap(&root, &id))
        .await
        .map_err(|_| Error::Closed)?
}

fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(Error::Access(format!(
            "Expected a regular file at {}",
            path.display()
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn digest(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok(bytes_to_hex(&hash.finalize()))
}

fn retained_export(dir: &Path) -> Result<bool> {
    if !dir.try_exists()? {
        return Ok(false);
    }
    for item in fs::read_dir(dir)? {
        let name = item?.file_name();
        if name
            .to_string_lossy()
            .strip_prefix("orca-data.json.sqlite-export.")
            .and_then(|s| s.strip_suffix(".json"))
            .is_some_and(|s| s.parse::<u64>().is_ok())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn bootstrap(root: &Path, id: &str) -> Result<ImportOutcome> {
    let db = profile_state_db_file(root, id);
    if exists(&db)? {
        return Ok(ImportOutcome::Existing);
    }
    if retained_export(&profile_dir(root, id))?
        || has_profile_state_authority_marker(&db)?
        || profile_state_db_files(&db)
            .iter()
            .skip(1)
            .any(|p| p.symlink_metadata().is_ok())
        || (profile_dir(root, id).try_exists()? && !list_database_backups(&db)?.is_empty())
    {
        return Err(Error::AuthorityMissing(db));
    }
    let mut sources = vec![profile_data_file(root, id)];
    if id == DEFAULT_LOCAL_ORCA_PROFILE_ID {
        sources.push(legacy_data_file_path(root));
    }
    for primary in sources {
        let primary_hash = exists(&primary)?.then(|| digest(&primary)).transpose()?;
        let mut invalid = None;
        for source in std::iter::once(primary.clone())
            .chain((0..LEGACY_BACKUP_COUNT).map(|i| profile_backup_path(&primary, i)))
        {
            if !exists(&source)? {
                if source == primary && primary_hash.is_some() {
                    return Err(Error::Access(
                        "Legacy JSON disappeared during import".into(),
                    ));
                }
                continue;
            }
            let Some(accepted) = primary_hash.as_deref() else {
                return Err(Error::Backup(
                    "Legacy JSON missing while backups remain".into(),
                ));
            };
            let dir = profile_dir(root, id);
            fs::create_dir_all(&dir)?;
            let stage = tempfile::Builder::new()
                .prefix(".profile-import-")
                .tempdir_in(&dir)?;
            let path = stage.path().join(PROFILE_STATE_DATABASE_FILE_NAME);
            let (domains, hash) = match build(&path, id, &source, accepted) {
                Ok(n) => n,
                Err(Error::Json(e)) if !e.is_io() => {
                    invalid = Some(Error::Json(e));
                    continue;
                }
                Err(e) => return Err(e),
            };
            fs::OpenOptions::new().write(true).open(&path)?.sync_all()?;
            if digest(&primary)? != accepted
                || (source == primary && hash != accepted)
                || (source != primary && digest(&source)? != hash)
            {
                return Err(Error::Access("Legacy JSON changed during import".into()));
            }
            match fs::hard_link(&path, &db) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    return Ok(ImportOutcome::Existing);
                }
                Err(e) => return Err(e.into()),
            }
            best_effort_sync_dir(&dir);
            ensure_profile_state_authority_marker(&db)?;
            return Ok(ImportOutcome::Imported { source, domains });
        }
        if let Some(err) = invalid {
            return Err(err);
        }
    }
    Ok(ImportOutcome::NoSource)
}

struct HashReader(fs::File, Sha256);
impl Read for HashReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        self.1.update(&buf[..n]);
        Ok(n)
    }
}

fn build(path: &Path, id: &str, source: &Path, primary_hash: &str) -> Result<(usize, String)> {
    let mut input = HashReader(fs::File::open(source)?, Sha256::new());
    let mut conn = Connection::open(path)?;
    if orca_db::harden_database_files(path) != 0 {
        return Err(Error::Access("Cannot secure staged database".into()));
    }
    migrate_profile_state_schema(&mut conn, 0, id)?;
    ensure_document_parts_tables(&conn)?;
    let tx = conn.transaction()?;
    clear_automation_runs(&tx)?;
    let mut de =
        serde_json::Deserializer::from_reader(BufReader::with_capacity(128 * 1024, &mut input));
    let count = (&mut de).deserialize_map(Domains(&tx))??;
    de.end()?;
    let hash = bytes_to_hex(&input.1.finalize());
    let acceptance = json!({"jsonHash":primary_hash,"acceptedRevision":1});
    tx.execute(
        "INSERT OR REPLACE INTO profile_state_meta(key,value) VALUES (?1,'1'),(?2,?3)",
        params![
            META_REVISION,
            META_LEGACY_JSON_ACCEPTANCE,
            acceptance.to_string()
        ],
    )?;
    tx.commit()?;
    let check: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    if check != "ok" {
        return Err(Error::SchemaValidation(check));
    }
    conn.close().map_err(|(_, e)| e)?;
    Ok((count, hash))
}

struct Domains<'a>(&'a Transaction<'a>);
impl<'de> Visitor<'de> for Domains<'_> {
    type Value = Result<usize>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a profile JSON object")
    }
    fn visit_map<M: MapAccess<'de>>(
        self,
        mut map: M,
    ) -> std::result::Result<Self::Value, M::Error> {
        let mut count = 0;
        let now = now_epoch_ms();
        while let Some((domain, raw)) = map.next_entry::<String, Box<RawValue>>()? {
            if let Err(err) = insert(self.0, &domain, raw.get(), now) {
                return Ok(Err(err));
            }
            count += 1;
        }
        Ok(Ok(count))
    }
}

fn insert(tx: &Transaction<'_>, domain: &str, raw: &str, now: i64) -> Result<()> {
    let version = PROFILE_STATE_DOCUMENT_VERSION;
    let payload = if domain == AUTOMATION_RUNS_DOMAIN
        && try_write_automation_runs(tx, Some(&serde_json::from_str(raw)?), version, 1, now)?
            .is_some()
    {
        "null"
    } else {
        raw
    };
    tx.execute(
        &format!(
            "INSERT INTO {TABLE_DOCUMENTS}
            (domain,payload,domain_version,revision,updated_at,content_hash)
            VALUES (?1,?2,?3,1,?4,?5)"
        ),
        params![domain, payload, version, now, sha256_hex(payload)],
    )?;
    Ok(())
}
