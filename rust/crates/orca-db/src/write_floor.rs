//! Port of src/main/sqlite/sqlite-schema-write-floor.ts: forward-only migrations by
//! `user_version`, plus a write floor (the lowest schema version that may still write the file).

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

use crate::error::Result;

pub struct Migration {
    pub sql: &'static str,
    /// Idempotent runner used instead of `sql` when set.
    pub apply: Option<fn(&Transaction<'_>) -> rusqlite::Result<()>>,
    /// A build without this step must not write the file (rename, drop, changed meaning, NOT NULL
    /// without default). Nullable columns, indexes, tables and triggers do not raise it.
    pub raises_write_floor: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaAccess {
    /// This build's schema or an older one.
    Current,
    /// A newer build's, whose floor lets this one write rows but not change the schema.
    Newer,
    /// A newer build's that this one must not write.
    ReadOnly,
}

pub fn user_version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
}

/// Reads only, so stores that must not touch a newer file can probe it first.
pub fn schema_access(conn: &Connection, known_version: i64) -> rusqlite::Result<SchemaAccess> {
    let version = user_version(conn)?;
    if version <= known_version {
        return Ok(SchemaAccess::Current);
    }
    Ok(if known_version >= stored_write_floor(conn, version)? {
        SchemaAccess::Newer
    } else {
        SchemaAccess::ReadOnly
    })
}

/// Records the floor; call inside the transaction that sets `user_version`.
pub fn write_write_floor(conn: &Connection, floor: i64) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_meta (
           key TEXT PRIMARY KEY,
           value INTEGER NOT NULL
         ) WITHOUT ROWID",
    )?;
    conn.execute(
        "INSERT INTO schema_meta (key, value) VALUES ('write_floor', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [floor],
    )?;
    Ok(())
}

/// The highest step among the first `version` that raises the floor.
pub fn write_floor_after(migrations: &[Migration], version: usize) -> i64 {
    (1..=version.min(migrations.len()))
        .rev()
        .find(|step| migrations[step - 1].raises_write_floor)
        .map_or(0, |step| step as i64)
}

/// Runs the steps a file lacks, each one transaction that also records the floor.
pub fn migrate_schema(conn: &mut Connection, migrations: &[Migration]) -> Result<SchemaAccess> {
    let known = migrations.len() as i64;
    loop {
        // Another process may advance the schema between steps.
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let access = schema_access(&tx, known)?;
        if access != SchemaAccess::Current {
            return Ok(access);
        }
        let version = user_version(&tx)?;
        let step = usize::try_from(version)
            .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, version))?;
        if version == known {
            let floor = write_floor_after(migrations, step);
            if version > 0 && floor < stored_write_floor(&tx, version)? {
                write_write_floor(&tx, floor)?;
            }
            tx.commit()?;
            return Ok(access);
        }
        let migration = &migrations[step];
        match migration.apply {
            Some(apply) => apply(&tx)?,
            None => tx.execute_batch(migration.sql)?,
        }
        write_write_floor(&tx, write_floor_after(migrations, step + 1))?;
        tx.execute_batch(&format!("PRAGMA user_version = {}", step + 1))?;
        tx.commit()?;
    }
}

/// Out-of-range or non-integer floors fall back to the version itself, as in the TS.
fn stored_write_floor(conn: &Connection, version: i64) -> rusqlite::Result<i64> {
    let has_meta: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_meta'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if has_meta.is_none() {
        return Ok(version);
    }
    let floor: Option<rusqlite::types::Value> = conn
        .query_row(
            "SELECT value FROM schema_meta WHERE key = 'write_floor'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(match floor {
        Some(rusqlite::types::Value::Integer(f)) if (0..=version).contains(&f) => f,
        _ => version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn step(sql: &'static str, raises: bool) -> Migration {
        Migration {
            sql,
            apply: None,
            raises_write_floor: raises,
        }
    }

    // Floors: step 2 raises it. Build v3 knows [1,2,3]; "v5" knows [1,2,3,4,5] with floors {2,5}.
    fn steps() -> Vec<Migration> {
        vec![
            step("CREATE TABLE t (a INTEGER)", false),
            step(
                "ALTER TABLE t ADD COLUMN b INTEGER NOT NULL DEFAULT 0",
                true,
            ),
            step("CREATE INDEX t_a ON t (a)", false),
            step("ALTER TABLE t ADD COLUMN c TEXT", false),
        ]
    }

    #[test]
    fn floor_is_highest_raising_step_and_recorded_per_step() {
        let m = steps();
        assert_eq!(write_floor_after(&m, 1), 0);
        assert_eq!(write_floor_after(&m, 4), 2);
        let mut conn = Connection::open_in_memory().unwrap();
        assert_eq!(
            migrate_schema(&mut conn, &m).unwrap(),
            SchemaAccess::Current
        );
        assert_eq!(user_version(&conn).unwrap(), 4);
        assert_eq!(stored_write_floor(&conn, 4).unwrap(), 2);
    }

    #[test]
    fn older_build_may_write_at_or_above_floor_but_not_below() {
        let m = steps();
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_schema(&mut conn, &m).unwrap();
        // Build knowing 3 steps >= floor 2: newer file, rows only.
        assert_eq!(schema_access(&conn, 3).unwrap(), SchemaAccess::Newer);
        assert_eq!(
            migrate_schema(&mut conn, &m[..3]).unwrap(),
            SchemaAccess::Newer
        );
        // Build knowing 1 step < floor 2: read-only.
        assert_eq!(schema_access(&conn, 1).unwrap(), SchemaAccess::ReadOnly);
        assert_eq!(
            migrate_schema(&mut conn, &m[..1]).unwrap(),
            SchemaAccess::ReadOnly
        );
        assert_eq!(user_version(&conn).unwrap(), 4);
    }

    #[test]
    fn file_without_recorded_floor_needs_its_own_version() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA user_version = 5").unwrap();
        assert_eq!(schema_access(&conn, 4).unwrap(), SchemaAccess::ReadOnly);
        // A corrupt floor above the version is ignored too.
        write_write_floor(&conn, 99).unwrap();
        assert_eq!(schema_access(&conn, 4).unwrap(), SchemaAccess::ReadOnly);
    }

    #[test]
    fn failed_step_rolls_back_its_ddl_floor_and_version() {
        let mut m = steps();
        m[2] = step("CREATE TABLE u (x INTEGER); THIS IS NOT SQL", false);
        let mut conn = Connection::open_in_memory().unwrap();
        assert!(migrate_schema(&mut conn, &m).is_err());
        assert_eq!(user_version(&conn).unwrap(), 2);
        let u: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name = 'u'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(u, 0);
        assert_eq!(stored_write_floor(&conn, 2).unwrap(), 2);
    }

    #[test]
    fn backfills_floor_for_file_written_before_floors_existed() {
        let m = steps();
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_schema(&mut conn, &m).unwrap();
        conn.execute_batch("DROP TABLE schema_meta").unwrap();
        assert_eq!(schema_access(&conn, 3).unwrap(), SchemaAccess::ReadOnly);
        migrate_schema(&mut conn, &m).unwrap();
        assert_eq!(schema_access(&conn, 3).unwrap(), SchemaAccess::Newer);
    }
}
