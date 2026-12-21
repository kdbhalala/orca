//! cargo run --release -p orca-db --example pool
use orca_db::{Db, DbConfig};
use std::time::Instant;

#[cfg(unix)]
fn rss_kib() -> Option<u64> {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    std::str::from_utf8(&out.stdout).ok()?.trim().parse().ok()
}

#[cfg(not(unix))]
fn rss_kib() -> Option<u64> {
    None
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let baseline = rss_kib();
    let db = Db::open(dir.path().join("bench.db"), DbConfig::default()).await?;
    db.write(|c| Ok(c.execute_batch("CREATE TABLE items(id INTEGER PRIMARY KEY, payload BLOB); INSERT INTO items VALUES(0, zeroblob(128))")?)).await?;
    let opened = rss_kib();
    let batch = async {
        let start = Instant::now();
        db.write_tx(|tx| {
            let mut insert = tx.prepare("INSERT INTO items VALUES(?, zeroblob(128))")?;
            for i in 1..=10000 {
                insert.execute([i])?;
            }
            Ok(())
        })
        .await?;
        orca_db::Result::Ok(start.elapsed())
    };
    let reads = async {
        let mut tasks = tokio::task::JoinSet::new();
        for lane in 0..4 {
            let db = db.clone();
            tasks.spawn(async move {
                let mut samples = Vec::with_capacity(250);
                for i in 0..250 {
                    let start = Instant::now();
                    let n = db.read(move |c| {
                        let mut stmt = c.prepare_cached(
                            "SELECT length(payload) FROM items WHERE id <= ? ORDER BY id DESC LIMIT 1"
                        )?;
                        Ok(stmt.query_row([i*40+lane], |r| r.get::<_, i64>(0))?)
                    }).await?;
                    assert_eq!(n,128);
                    samples.push(start.elapsed());
                }
                orca_db::Result::Ok(samples)
            });
        }
        let mut samples = Vec::new();
        while let Some(result) = tasks.join_next().await {
            samples.extend(result??);
        }
        samples.sort_unstable();
        Ok::<_, Box<dyn std::error::Error>>(samples[989])
    };
    let (elapsed, p99) = tokio::join!(batch, reads);
    println!(
        "10000 inserts {:?}, 1000 reads (4 concurrent) p99 {:?}",
        elapsed?, p99?
    );
    if let (Some(base), Some(open), Some(end)) = (baseline, opened, rss_kib()) {
        println!(
            "RSS KiB baseline {base}, open {open}, loaded {end}, loaded delta {:.3} MiB",
            end.saturating_sub(base) as f64 / 1024.
        );
    }
    db.close().await?;
    Ok(())
}
