//! cargo run --release -p orca-state --example bench_t30
use orca_state::space_scan::{CancelToken, SpaceScanOptions, scan_blocking};
use std::{fs, time::Instant};

fn main() -> std::io::Result<()> {
    let tmp = tempfile::tempdir()?;
    for d in 0..1000 {
        let dir = tmp.path().join(format!("d{}/s{}", d % 50, d));
        fs::create_dir_all(&dir)?;
        for f in 0..100 {
            fs::write(dir.join(format!("f{f}")), b"x")?;
        }
    }
    for threads in [1, 2, 4] {
        let start = Instant::now();
        let r = scan_blocking(
            tmp.path(),
            SpaceScanOptions { threads },
            &CancelToken::default(),
        )?;
        println!(
            "{threads} threads: {} files in {:?}",
            r.total.files,
            start.elapsed()
        );
    }
    Ok(())
}
