//! Measures Rust heap bytes above the prebuilt input and runtime baseline.
use orca_git::source_control::diff::{Limits, Parser, highlight};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Instant,
};
struct Meter;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
// SAFETY: allocation and release delegate unchanged layouts and pointers to System.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        // SAFETY: layout is supplied by the allocator caller.
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            PEAK.fetch_max(LIVE.fetch_add(l.size(), Relaxed) + l.size(), Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size(), Relaxed);
        // SAFETY: the original pointer and layout came from System.
        unsafe { System.dealloc(p, l) }
    }
}
#[global_allocator]
static ALLOC: Meter = Meter;

fn main() {
    let mut input =
        String::from("diff --git a/file b/file\n--- a/file\n+++ b/file\n@@ -1,2500 +1,2500 @@\n");
    for sign in ["-", "+"] {
        let value = if sign == "-" { "previous" } else { "updated" };
        for i in 0..2500 {
            input.push_str(&format!(
                "{sign}let key_{i} = config.{value}.get_or_default();\n"
            ))
        }
    }
    let mut times = [0u128; 21];
    let mut peak = 0;
    for time in &mut times {
        let base = LIVE.load(Relaxed);
        PEAK.store(base, Relaxed);
        let t = Instant::now();
        let mut parser = Parser::new(Limits::default());
        for chunk in input.as_bytes().chunks(8192) {
            parser.feed(chunk)
        }
        let diff = parser.finish();
        let mut changes = 0;
        for (a, b) in diff
            .expand(0, 0)
            .unwrap()
            .zip(diff.expand(0, 0).unwrap().skip(2500))
        {
            highlight(&a[1..], &b[1..], |tag, range| {
                black_box((tag, range));
                changes += 1
            });
        }
        assert!(changes >= 5000);
        *time = t.elapsed().as_micros();
        peak = peak.max(PEAK.load(Relaxed) - base);
    }
    times.sort();
    println!(
        "5000 changed lines, 2500 word comparisons, 21 runs: median {} us, max {} us, peak {peak} bytes",
        times[10], times[20]
    );
}
