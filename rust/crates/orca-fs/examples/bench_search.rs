//! Benchmark: 10k-file synthetic tree (wrapper overhead vs raw `rg`) and 1M-match bounded streaming.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
use std::time::Instant;

use orca_fs::search::{
    BundledRipgrepEnv, SearchOptions, build_rg_args, bundled_ripgrep_command, run_text_search,
};

#[cfg(unix)]
fn peak_rss_bytes() -> u64 {
    #[repr(C)]
    struct Rusage {
        ru_utime: [i64; 2],
        ru_stime: [i64; 2],
        ru_maxrss: i64,
        _rest: [i64; 13],
    }
    unsafe extern "C" {
        fn getrusage(who: i32, usage: *mut Rusage) -> i32;
    }
    let mut usage = Rusage {
        ru_utime: [0; 2],
        ru_stime: [0; 2],
        ru_maxrss: 0,
        _rest: [0; 13],
    };
    // RUSAGE_SELF = 0. On macOS ru_maxrss is in bytes; on Linux it is in KiB.
    // SAFETY: `usage` is a properly aligned, writable stack struct matching POSIX `struct rusage`.
    let rc = unsafe { getrusage(0, &mut usage) };
    if rc != 0 {
        return 0;
    }
    #[cfg(target_os = "macos")]
    {
        usage.ru_maxrss as u64
    }
    #[cfg(not(target_os = "macos"))]
    {
        (usage.ru_maxrss as u64) * 1024
    }
}

#[cfg(not(unix))]
fn peak_rss_bytes() -> u64 {
    0
}

fn create_10k_tree(root: &Path) {
    for dir_idx in 0..100 {
        let dir = root.join(format!("dir_{dir_idx:03}"));
        fs::create_dir_all(&dir).expect("mkdir");
        for file_idx in 0..100 {
            let path = dir.join(format!("file_{file_idx:03}.txt"));
            let mut body = String::from("alpha beta gamma delta\nline two content\n");
            if dir_idx % 20 == 0 && file_idx == 7 {
                body.push_str("ORCA_BENCH_NEEDLE found here\n");
            }
            fs::write(path, body).expect("write");
        }
    }
}

fn create_1m_match_file(root: &Path) {
    for i in 0..10 {
        let path = root.join(format!("million-{i}.txt"));
        let mut file = fs::File::create(path).expect("create");
        let chunk = "ORCA_1M_NEEDLE row\n".repeat(10_000);
        for _ in 0..10 {
            file.write_all(chunk.as_bytes()).expect("write");
        }
        file.flush().expect("flush");
    }
}

#[tokio::main]
async fn main() {
    let base = tempfile::tempdir().expect("tempdir");
    let tree_root = base.path().join("tree10k");
    fs::create_dir_all(&tree_root).expect("mkdir");
    create_10k_tree(&tree_root);

    let rg = bundled_ripgrep_command(false, &BundledRipgrepEnv::current_dev());
    let opts = SearchOptions {
        query: "ORCA_BENCH_NEEDLE".to_string(),
        root_path: tree_root.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let args = build_rg_args(&opts.query, ".", &opts);

    // Warm filesystem cache
    let _ = run_text_search(&opts, None).await.expect("warmup");
    let _ = tokio::process::Command::new(&rg)
        .args(&args)
        .current_dir(&tree_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .expect("raw warmup");

    let runs = 7usize;
    let mut raw_ms = Vec::with_capacity(runs);
    let mut wrap_ms = Vec::with_capacity(runs);
    let mut match_count = 0usize;

    for _ in 0..runs {
        let t0 = Instant::now();
        let out = tokio::process::Command::new(&rg)
            .args(&args)
            .current_dir(&tree_root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .await
            .expect("raw rg");
        raw_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        assert!(out.status.success());

        let t1 = Instant::now();
        let res = run_text_search(&opts, None).await.expect("wrapped rg");
        wrap_ms.push(t1.elapsed().as_secs_f64() * 1000.0);
        match_count = res.total_matches;
    }

    raw_ms.sort_by(f64::total_cmp);
    wrap_ms.sort_by(f64::total_cmp);
    assert_eq!(match_count, 5);
    let raw_med = raw_ms[runs / 2];
    let wrap_med = wrap_ms[runs / 2];
    println!(
        "10k-file search ({match_count} matches, median of {runs}): raw={raw_med:.2} ms, wrapper={wrap_med:.2} ms, overhead={:.2} ms",
        wrap_med - raw_med
    );

    let big_root = base.path().join("big1m");
    fs::create_dir_all(&big_root).expect("mkdir");
    create_1m_match_file(&big_root);
    let rss_before = peak_rss_bytes();
    let t_big = Instant::now();
    let big_res = run_text_search(
        &SearchOptions {
            query: "ORCA_1M_NEEDLE".to_string(),
            root_path: big_root.to_string_lossy().into_owned(),
            ..Default::default()
        },
        None,
    )
    .await
    .expect("1m search");
    assert_eq!(big_res.total_matches, 2000);
    assert!(big_res.truncated);
    let big_ms = t_big.elapsed().as_secs_f64() * 1000.0;
    let rss_after = peak_rss_bytes();
    println!(
        "1M-match search: totalMatches={}, truncated={}, elapsed={big_ms:.2} ms, peakRSS_before={:.2} MiB, peakRSS_after={:.2} MiB",
        big_res.total_matches,
        big_res.truncated,
        rss_before as f64 / (1024.0 * 1024.0),
        rss_after as f64 / (1024.0 * 1024.0),
    );
}
