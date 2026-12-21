//! Measures idle RSS per open SSH connection and exec round-trip overhead vs OpenSSH ControlMaster.
//! Run with: `cargo run --release -p orca-ssh --example ssh_bench`

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use orca_ssh::{
    ExecOptions, HostKeyPolicy, NoopCredentialPrompter, NoopHostKeyStore, RejectUnknownPrompter,
    SshClient, SshClientOptions, SshTarget,
};

fn current_rss_kib() -> Option<u64> {
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

fn find_bin(candidates: &[&str]) -> Option<PathBuf> {
    candidates
        .iter()
        .map(Path::new)
        .find(|p| p.exists())
        .map(Path::to_path_buf)
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("SSH benchmark fixture")
        .local_addr()
        .expect("SSH benchmark fixture")
        .port()
}

struct BenchSshd {
    _dir: tempfile::TempDir,
    port: u16,
    user: String,
    key: PathBuf,
    known_hosts: PathBuf,
    child: Child,
}

impl Drop for BenchSshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_sshd() -> BenchSshd {
    let sshd = find_bin(&["/usr/sbin/sshd", "/usr/bin/sshd"]).expect("sshd not found");
    let keygen = find_bin(&["/usr/bin/ssh-keygen"]).expect("ssh-keygen not found");
    let dir = tempfile::tempdir().expect("SSH benchmark fixture");
    let root = dir.path();
    let host_key = root.join("host_ed25519");
    let key = root.join("client_ed25519");
    for k in [&host_key, &key] {
        let st = Command::new(&keygen)
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(k)
            .status()
            .expect("SSH benchmark fixture");
        assert!(st.success());
    }
    let pub_key =
        std::fs::read_to_string(root.join("client_ed25519.pub")).expect("SSH benchmark fixture");
    let auth_keys = root.join("authorized_keys");
    std::fs::write(&auth_keys, pub_key).expect("SSH benchmark fixture");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&auth_keys, std::fs::Permissions::from_mode(0o600));
        let _ = std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600));
        let _ = std::fs::set_permissions(&host_key, std::fs::Permissions::from_mode(0o600));
    }
    let port = free_port();
    let host_pub =
        std::fs::read_to_string(root.join("host_ed25519.pub")).expect("SSH benchmark fixture");
    let fields: Vec<&str> = host_pub.split_whitespace().collect();
    let known_hosts = root.join("known_hosts");
    std::fs::write(
        &known_hosts,
        format!("[127.0.0.1]:{port} {} {}\n", fields[0], fields[1]),
    )
    .expect("SSH benchmark fixture");
    let cfg = root.join("sshd_config");
    std::fs::write(
        &cfg,
        format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\nPidFile {}\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\nStrictModes no\nMaxSessions 64\nMaxStartups 64:30:100\nLogLevel ERROR\n",
            host_key.display(),
            auth_keys.display(),
            root.join("sshd.pid").display()
        ),
    )
    .expect("SSH benchmark fixture");
    let child = Command::new(&sshd)
        .args(["-D", "-e", "-f"])
        .arg(&cfg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("SSH benchmark fixture");
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let user = std::env::var("USER").unwrap_or_else(|_| "root".to_string());
    BenchSshd {
        _dir: dir,
        port,
        user,
        key,
        known_hosts,
        child,
    }
}

fn percentile_us(samples: &mut [f64], p: f64) -> f64 {
    samples.sort_by(|a, b| a.partial_cmp(b).expect("SSH benchmark fixture"));
    let idx = ((samples.len() as f64 - 1.0) * p).round() as usize;
    samples[idx.min(samples.len() - 1)]
}

#[tokio::main]
async fn main() {
    let sshd = start_sshd();
    let mut target = SshTarget::new("127.0.0.1", sshd.port, &sshd.user);
    target.identity_file = Some(sshd.key.to_string_lossy().into_owned());
    target.identity_agent = Some("none".to_string());
    let opts = SshClientOptions {
        resolve_ssh_config: false,
        known_hosts_files: Some(vec![sshd.known_hosts.clone()]),
        include_agent: false,
        include_private_keys: true,
        host_key_policy: HostKeyPolicy::Standard,
        ..Default::default()
    };

    // Warm up one connection before measuring baseline RSS.
    let warmup = SshClient::connect(
        &target,
        &opts,
        Arc::new(NoopHostKeyStore),
        Arc::new(RejectUnknownPrompter),
        Arc::new(NoopCredentialPrompter),
    )
    .await
    .expect("warmup connect");
    let _ = warmup
        .exec_output("true", ExecOptions::default())
        .await
        .expect("SSH benchmark fixture");

    // Exec round-trip benchmark: russh (100 iterations).
    let iters = 100usize;
    let mut russh_us = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        let out = warmup
            .exec_output("true", ExecOptions::default())
            .await
            .expect("SSH benchmark fixture");
        assert!(out.status.success());
        russh_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
    }

    // Idle RSS per open connection: open 20 idle connections.
    let rss_before_kib = current_rss_kib().expect("ps RSS");
    let mut conns = Vec::new();
    let n_conns = 20usize;
    for _ in 0..n_conns {
        let c = SshClient::connect(
            &target,
            &opts,
            Arc::new(NoopHostKeyStore),
            Arc::new(RejectUnknownPrompter),
            Arc::new(NoopCredentialPrompter),
        )
        .await
        .expect("bench connect");
        conns.push(c);
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let rss_after_kib = current_rss_kib().expect("ps RSS");
    let delta_kib = rss_after_kib.saturating_sub(rss_before_kib);
    let per_conn_kib = delta_kib as f64 / n_conns as f64;

    // OpenSSH ControlMaster `ssh host true` benchmark (100 iterations).
    let ctl = sshd._dir.path().join("cm.sock");
    let common_args = [
        "-F",
        "none",
        "-o",
        "IdentityAgent=none",
        "-o",
        "GlobalKnownHostsFile=none",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ControlMaster=auto",
        "-o",
        &format!("ControlPath={}", ctl.display()),
        "-o",
        "ControlPersist=60",
        "-o",
        "BatchMode=yes",
        "-o",
        &format!("UserKnownHostsFile={}", sshd.known_hosts.display()),
        "-o",
        "IdentitiesOnly=yes",
        "-i",
        &sshd.key.to_string_lossy(),
        "-p",
        &sshd.port.to_string(),
        &format!("{}@127.0.0.1", sshd.user),
    ];
    let warm_st = Command::new("ssh")
        .args(common_args)
        .arg("true")
        .status()
        .expect("ssh controlmaster warmup");
    assert!(warm_st.success());
    let mut openssh_us = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        let st = Command::new("ssh")
            .args(common_args)
            .arg("true")
            .status()
            .expect("SSH benchmark fixture");
        assert!(st.success());
        openssh_us.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
    }
    let _ = Command::new("ssh")
        .args([
            "-F",
            "none",
            "-O",
            "exit",
            "-o",
            &format!("ControlPath={}", ctl.display()),
            "127.0.0.1",
        ])
        .status();

    println!(
        "RSS baseline (1 warmup conn): {:.2} MiB",
        rss_before_kib as f64 / 1024.0
    );
    println!(
        "RSS after +{n_conns} idle conns: {:.2} MiB",
        rss_after_kib as f64 / 1024.0
    );
    println!(
        "RSS per idle conn: {:.1} KiB ({:.3} MiB)",
        per_conn_kib,
        per_conn_kib / 1024.0
    );
    println!(
        "russh `true` exec ({iters} iters): p50 = {:.0} us ({:.2} ms), p99 = {:.0} us ({:.2} ms)",
        percentile_us(&mut russh_us, 0.50),
        percentile_us(&mut russh_us, 0.50) / 1000.0,
        percentile_us(&mut russh_us, 0.99),
        percentile_us(&mut russh_us, 0.99) / 1000.0,
    );
    println!(
        "OpenSSH ControlMaster `ssh true` ({iters} iters): p50 = {:.0} us ({:.2} ms), p99 = {:.0} us ({:.2} ms)",
        percentile_us(&mut openssh_us, 0.50),
        percentile_us(&mut openssh_us, 0.50) / 1000.0,
        percentile_us(&mut openssh_us, 0.99),
        percentile_us(&mut openssh_us, 0.99) / 1000.0,
    );

    for c in conns {
        let _ = c.close().await;
    }
    let _ = warmup.close().await;
}
