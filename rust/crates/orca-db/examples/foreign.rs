//! cargo run --release -p orca-db --example foreign
//! T09 targets: under 100 ms for a 50 MB database, 1-2 MiB transient RSS.
use std::path::Path;
use std::time::Instant;

use orca_db::foreign::{opencode, read_database};

const RUNS: usize = 20;

#[cfg(unix)]
fn rss_kib() -> u64 {
    std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok()?.trim().parse().ok())
        .unwrap_or(0)
}

#[cfg(not(unix))]
fn rss_kib() -> u64 {
    0
}

fn measure(label: &str, mut job: impl FnMut()) {
    let before = rss_kib();
    let mut samples: Vec<_> = (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            job();
            start.elapsed()
        })
        .collect();
    let after = rss_kib();
    samples.sort_unstable();
    println!(
        "{label}: median {:?}, max {:?}, RSS {before} -> {after} KiB",
        samples[RUNS / 2],
        samples[RUNS - 1]
    );
}

fn list(path: &Path) {
    let rows = opencode::list_sessions(path, opencode::Generation::V1, None);
    assert_eq!(rows.map(|rows| rows.len()).unwrap_or(0), 1000);
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("opencode.db");
    let writer = rusqlite::Connection::open(&path)?;
    writer.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
         CREATE TABLE session(id TEXT PRIMARY KEY, directory TEXT, time_created, time_updated);
         CREATE TABLE part(id INTEGER PRIMARY KEY, data BLOB);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1000)
           INSERT INTO session SELECT 's' || i, '/w', i, i FROM n;
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 12800)
           INSERT INTO part SELECT i, randomblob(4000) FROM n;
         PRAGMA wal_checkpoint(TRUNCATE);",
    )?;
    println!("database {} bytes", path.metadata()?.len());
    measure("no live WAL (immutable open)", || list(&path));

    writer.execute(
        "UPDATE part SET data = randomblob(4000) WHERE id <= 1000",
        [],
    )?;
    let wal = dir.path().join("opencode.db-wal");
    println!("WAL {} bytes", wal.metadata()?.len());
    measure("live WAL (temp copy)", || list(&path));

    let target = dir.path().join("streamed");
    measure("streamed copy, no reflink", || {
        let copied = std::fs::File::open(&path)
            .and_then(|mut from| std::io::copy(&mut from, &mut std::fs::File::create(&target)?));
        assert!(copied.is_ok());
    });
    measure("full scan of the copy", || {
        let bytes = read_database(&path, u64::MAX, |conn| {
            Ok(
                conn.query_row("SELECT sum(length(data)) FROM part", [], |r| {
                    r.get::<_, i64>(0)
                })?,
            )
        });
        assert_eq!(bytes.unwrap_or(0), 12800 * 4000);
    });
    Ok(())
}
