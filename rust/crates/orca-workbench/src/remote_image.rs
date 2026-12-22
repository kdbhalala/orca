//! Remote preview images. A document must not reach this machine or its network.

use reqwest::{Client, Url, redirect::Policy};
use std::{
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};

const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

fn public(ip: IpAddr) -> bool {
    let v4 = |ip: Ipv4Addr| {
        let [a, b, ..] = ip.octets();
        !(ip.is_private()
            || ip.is_loopback()
            || ip.is_link_local()
            || ip.is_multicast()
            || a == 0
            || a >= 240
            || (a == 100 && (64..128).contains(&b)))
    };
    match ip.to_canonical() {
        IpAddr::V4(ip) => v4(ip),
        // Global unicast only, without 6to4, which embeds an IPv4 address.
        IpAddr::V6(ip) => ip.segments()[0] & 0xe000 == 0x2000 && ip.segments()[0] != 0x2002,
    }
}

pub(crate) async fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let err = |e: reqwest::Error| e.to_string();
    let mut url = Url::parse(url).map_err(|e| e.to_string())?;
    // Redirects are followed by hand so each hop is checked.
    for _ in 0..=MAX_REDIRECTS {
        if !matches!(url.scheme(), "http" | "https") {
            return Err("Unsupported image address".into());
        }
        let addrs = url.socket_addrs(|| None).map_err(|e| e.to_string())?;
        if addrs.is_empty() || !addrs.iter().all(|a| public(a.ip())) {
            return Err("Images from private addresses are not loaded".into());
        }
        let mut client = Client::builder()
            .redirect(Policy::none())
            // A proxy resolves names itself, which would undo the address check.
            .no_proxy()
            .timeout(Duration::from_secs(10));
        // Pins the checked addresses so a second DNS answer cannot differ.
        if let Some(domain) = url.domain() {
            client = client.resolve_to_addrs(domain, &addrs);
        }
        let client = client.build().map_err(err)?;
        let mut response = client.get(url.clone()).send().await.map_err(err)?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or("Invalid redirect")?;
            url = url.join(location).map_err(|e| e.to_string())?;
            continue;
        }
        response.error_for_status_ref().map_err(err)?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(err)? {
            if bytes.len() + chunk.len() > MAX_BYTES {
                return Err("Remote image exceeds 32 MiB".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        return Ok(bytes);
    }
    Err("Too many redirects".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_public_addresses_load() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.64.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "fe80::1",
            "fd00::1",
            "2002:7f00:1::",
        ] {
            assert!(!super::public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "93.184.216.34", "2606:4700:4700::1111"] {
            assert!(super::public(ip.parse().unwrap()), "{ip}");
        }
    }
}
