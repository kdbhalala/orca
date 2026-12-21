use super::*;
#[cfg(target_os = "linux")]
use std::{collections::HashMap, fs, io::BufRead};
fn parse(line: &str) -> Option<(u64, SocketAddr)> {
    let mut fields = line.split_ascii_whitespace();
    let (addr, port) = fields.nth(1)?.split_once(':')?;
    if fields.nth(1)? != "0A" {
        return None;
    }
    let inode = fields.nth(5)?.parse().ok()?;
    let word = |s: &str| u32::from_str_radix(s, 16).ok().map(u32::to_ne_bytes);
    let ip = match addr.len() {
        8 => IpAddr::from(word(addr)?),
        32 if addr.is_ascii() => {
            let mut bytes = [0; 16];
            for (i, out) in bytes.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                out.copy_from_slice(&word(&addr[i * 8..i * 8 + 8])?)
            }
            IpAddr::from(bytes)
        }
        _ => return None,
    };
    Some((
        inode,
        SocketAddr::new(ip, u16::from_str_radix(port, 16).ok()?),
    ))
}
#[cfg(target_os = "linux")]
pub fn scan(roots: &[u32]) -> io::Result<Vec<Listener>> {
    let mut owners: HashMap<u64, Vec<u32>> = HashMap::new();
    walk(roots, |pid, next| {
        for thread in fs::read_dir(format!("/proc/{pid}/task"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Ok(text) = fs::read_to_string(thread.path().join("children")) {
                next.extend(
                    text.split_whitespace()
                        .filter_map(|s| s.parse::<u32>().ok()),
                )
            }
        }
        for fd in fs::read_dir(format!("/proc/{pid}/fd"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let Ok(path) = fs::read_link(fd.path()) else {
                continue;
            };
            if let Some(inode) = path
                .to_str()
                .and_then(|s| s.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok())
            {
                owners.entry(inode).or_default().push(pid);
            }
        }
    });
    let mut rows = vec![];
    if owners.is_empty() {
        return Ok(rows);
    }
    for name in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let file = match fs::File::open(name) {
            Err(e) if name.ends_with('6') && e.kind() == io::ErrorKind::NotFound => continue,
            v => v?,
        };
        for line in io::BufReader::new(file).lines() {
            if let Some((inode, address)) = parse(&line?)
                && let Some(pids) = owners.get(&inode)
            {
                rows.extend(pids.iter().map(|&pid| Listener { pid, address }));
            }
        }
    }
    Ok(rows)
}

#[cfg(all(test, target_endian = "little"))]
#[test]
fn proc_rows_keep_listener_inode_and_native_word_order() {
    let row =
        "  0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 12345 1";
    assert_eq!(
        parse(row),
        Some((12345, SocketAddr::from(([127, 0, 0, 1], 8080))))
    );
    assert_eq!(
        parse(&row.replace("0100007F", "00000000000000000000000001000000")),
        Some((
            12345,
            SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 8080))
        ))
    );
    assert_eq!(parse(&row.replace(" 0A ", " 01 ")), None);
}
