//! cargo run -p orca-ssh --example managed_bench -- target/release/orcad
use orca_ssh::managed_server::{Activation, Artifact, Platform, Policy, Update};
use sha2::{Digest, Sha256};
use std::{io, process::Command};

fn rss() -> io::Result<i64> {
    let output = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()?;
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .map_err(io::Error::other)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().to_string_lossy().replace('\\', "/");
    let binary = std::env::args_os()
        .nth(1)
        .ok_or_else(|| io::Error::other("expected orcad path"))?;
    if let Some(output) = std::env::args_os().nth(2) {
        let bytes = std::fs::read(binary)?;
        Artifact::pack(&bytes[..], std::fs::File::create(output)?)?;
        std::io::Write::write_all(&mut io::stdout(), &Sha256::digest(bytes))?;
        return Ok(());
    }
    let frame = dir.path().join("release.zst");
    let release = Command::new(std::env::current_exe()?)
        .arg(&binary)
        .arg(&frame)
        .output()?;
    if !release.status.success() {
        return Err(io::Error::other("packaging failed"));
    }
    println!(
        "{} bytes -> {} bytes",
        std::fs::metadata(binary)?.len(),
        std::fs::metadata(&frame)?.len()
    );
    let before = rss()?;
    let update = Update {
        directory: &path,
        platform: if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Posix
        },
        policy: Policy::ManualOnly,
        automatic: false,
        activation: Activation::Stopped,
    };
    std::hint::black_box(&update);
    println!("idle manager RSS delta {} KiB", rss()? - before);
    let artifact = Artifact::new(
        frame,
        release
            .stdout
            .try_into()
            .map_err(|_| io::Error::other("bad digest"))?,
    );
    update.install_local(&artifact).await?;
    drop(artifact);
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    println!("post-install process RSS delta {} KiB", rss()? - before);
    Ok(())
}
