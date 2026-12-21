//! cargo run --release -p orca-mobile --example bench
use orca_mobile::channels::{BinaryChannels, Opcode, encode};
use orca_mobile::v2::{Cipher, Direction, FrameChannel, PayloadKind};
use std::{process::Command, time::Instant};

fn rss_kib() -> i64 {
    let o = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().parse().unwrap()
}

fn main() {
    let payload = vec![0x5au8; 16 * 1024];
    for cipher in [Cipher::Aes256Gcm, Cipher::Xsalsa20Poly1305] {
        let mut tx = FrameChannel::new([1; 32], [2; 32], Direction::DesktopToMobile, cipher);
        let mut rx = FrameChannel::new([1; 32], [2; 32], Direction::DesktopToMobile, cipher);
        let n = 20_000;
        let t = Instant::now();
        for _ in 0..n {
            let ch = encode(Opcode::Data, 1, &payload).unwrap();
            let f = tx.seal(PayloadKind::Binary, &ch).unwrap();
            assert!(rx.open(PayloadKind::Binary, &f).is_some());
        }
        let s = t.elapsed().as_secs_f64();
        println!(
            "{cipher:?}: {:.0} MiB/s seal+open, {:.2} us/frame (16 KiB)",
            n as f64 * 16.0 / 1024.0 / s,
            s / n as f64 * 1e6
        );
    }
    let before = rss_kib();
    let mut clients = Vec::new();
    for i in 0..100 {
        let mut ch = BinaryChannels::default();
        ch.open(&format!("s{i}"), 1).unwrap();
        clients.push((
            ch,
            FrameChannel::new(
                [i as u8; 32],
                [2; 32],
                Direction::MobileToDesktop,
                Cipher::Aes256Gcm,
            ),
            FrameChannel::new(
                [i as u8; 32],
                [2; 32],
                Direction::DesktopToMobile,
                Cipher::Aes256Gcm,
            ),
        ));
    }
    println!(
        "idle RSS per paired client: {} bytes",
        (rss_kib() - before) * 1024 / 100
    );
    std::hint::black_box(&clients);
}
