//! Benchmarks for T25 (idle RSS with 20 watched 10k-file roots) and T26 (10k-entry dir listing).

use std::fs;
use std::path::Path;
use std::time::Instant;

use orca_fs::ops::{ListDirOptions, WorkspacePathGuard, list_dir_sync};
use orca_fs::watch::WatchManager;

#[cfg(target_os = "macos")]
fn current_rss_bytes() -> u64 {
    #[repr(C)]
    struct MachTaskBasicInfo {
        virtual_size: u64,
        resident_size: u64,
        resident_size_max: u64,
        user_time: [u32; 2],
        system_time: [u32; 2],
        policy: i32,
        suspend_count: i32,
    }
    unsafe extern "C" {
        fn mach_task_self() -> u32;
        fn task_info(
            target_task: u32,
            flavor: i32,
            task_info_out: *mut MachTaskBasicInfo,
            task_info_out_cnt: *mut u32,
        ) -> i32;
    }
    const MACH_TASK_BASIC_INFO: i32 = 20;
    let mut info = MachTaskBasicInfo {
        virtual_size: 0,
        resident_size: 0,
        resident_size_max: 0,
        user_time: [0; 2],
        system_time: [0; 2],
        policy: 0,
        suspend_count: 0,
    };
    let mut count = (std::mem::size_of::<MachTaskBasicInfo>() / std::mem::size_of::<u32>()) as u32;
    // SAFETY: `info` is a properly sized, aligned output struct for MACH_TASK_BASIC_INFO.
    let kr = unsafe {
        task_info(
            mach_task_self(),
            MACH_TASK_BASIC_INFO,
            &mut info,
            &mut count,
        )
    };
    if kr == 0 { info.resident_size } else { 0 }
}

#[cfg(target_os = "linux")]
fn current_rss_bytes() -> u64 {
    let Ok(statm) = fs::read_to_string("/proc/self/statm") else {
        return 0;
    };
    let pages: u64 = statm
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    pages * 4096
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn current_rss_bytes() -> u64 {
    0
}

fn create_flat_10k_dir(dir: &Path) {
    fs::create_dir_all(dir).expect("mkdir flat");
    for i in 0..10_000 {
        let p = dir.join(format!("entry_{i:05}.txt"));
        fs::write(p, "").expect("touch");
    }
}

fn create_10k_tree(root: &Path) {
    for d in 0..100 {
        let sub = root.join(format!("dir_{d:02}"));
        fs::create_dir_all(&sub).expect("mkdir sub");
        for f in 0..100 {
            fs::write(sub.join(format!("file_{f:02}.rs")), "").expect("touch");
        }
    }
}

#[tokio::main]
async fn main() {
    let base = tempfile::tempdir().expect("tempdir");

    // Benchmark 1: list 10k-entry directory.
    let flat_dir = base.path().join("flat_10k");
    create_flat_10k_dir(&flat_dir);
    let guard = WorkspacePathGuard::new(&flat_dir);
    let opts = ListDirOptions::default();

    // Warm up.
    let warmup = list_dir_sync(&guard, &flat_dir, &opts).expect("warmup list");
    assert_eq!(warmup.total, 10_000);

    let runs = 9usize;
    let mut times_ms = Vec::with_capacity(runs);
    for _ in 0..runs {
        let t0 = Instant::now();
        let res = list_dir_sync(&guard, &flat_dir, &opts).expect("list 10k");
        let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(res.total, 10_000);
        times_ms.push(elapsed);
    }
    times_ms.sort_by(|a, b| a.total_cmp(b));
    let median_ms = times_ms[runs / 2];
    println!(
        "list_10k_dir: median={median_ms:.2} ms min={:.2} ms max={:.2} ms (target <= 10.00 ms)",
        times_ms[0],
        times_ms[runs - 1]
    );

    // Benchmark 2: idle RSS delta with 20 watched roots of 10k files each.
    let mut roots = Vec::with_capacity(20);
    for r in 0..20 {
        let root = base.path().join(format!("watched_{r:02}"));
        create_10k_tree(&root);
        roots.push(root);
    }

    let rss_before = current_rss_bytes();
    let mgr = WatchManager::new();
    let mut subs = Vec::with_capacity(20);
    for root in &roots {
        subs.push(mgr.watch_default(root).expect("watch root"));
    }
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let rss_after = current_rss_bytes();
    let delta_mib = (rss_after.saturating_sub(rss_before)) as f64 / (1024.0 * 1024.0);
    let total_mib = rss_after as f64 / (1024.0 * 1024.0);
    println!(
        "watch_20x10k_idle: roots={} rss_before={:.2} MiB rss_after={:.2} MiB delta={delta_mib:.2} MiB (target <= 8.00 MiB)",
        mgr.active_root_count(),
        rss_before as f64 / (1024.0 * 1024.0),
        total_mib,
    );

    drop(subs);
    assert_eq!(mgr.active_root_count(), 0);
}
