//! Chromium and Firefox cookie tables. Encrypted values are returned as stored; T63 decrypts them.
//! Ports prepare-import.ts, browser-cookie-firefox-import.ts and browser-site-cookie-query.ts.

use std::path::Path;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, Row};
use url::Url;

use super::{Result, Secret, bytes, columns, integer, number, read_database, text};

const MAX_COPY_BYTES: u64 = 512 * 1024 * 1024;
/// Chromium counts microseconds from 1601-01-01.
const CHROMIUM_EPOCH_OFFSET_US: i64 = 11_644_473_600_000_000;
const HOST_FILTER: &str = "(host = ?1 OR host = '.' || ?1 OR host LIKE ?2 ESCAPE '\\')";

/// A cookie whose partition cannot be read must be skipped: importing it unpartitioned would
/// replace the site's own session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Partition {
    Unpartitioned,
    Partitioned {
        top_level_site: String,
        has_cross_site_ancestor: bool,
    },
    Unreadable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromiumCookie {
    pub host: String,
    pub name: String,
    pub path: String,
    /// Plain value; empty when `encrypted_value` is set.
    pub value: Secret<Vec<u8>>,
    pub encrypted_value: Secret<Vec<u8>>,
    /// Microseconds since 1601; 0 marks a session cookie.
    pub expires_utc: i64,
    pub secure: bool,
    pub http_only: bool,
    /// -1 when unspecified.
    pub same_site: i64,
    pub priority: i64,
    pub partition: Partition,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChromiumCookies {
    /// Version 24 added a host hash before the encrypted plaintext, so decryption needs this.
    pub schema_version: Option<i64>,
    pub cookies: Vec<ChromiumCookie>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FirefoxCookie {
    pub host: String,
    pub name: String,
    pub path: String,
    pub value: Secret<String>,
    /// Seconds since 1970; 0 marks a session cookie.
    pub expiry: f64,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: i64,
    /// `None` for containers, private windows and first-party isolation: never import those.
    pub partition_key: Option<String>,
    /// `None` when the stored flag was not 0 or 1.
    pub partitioned_attribute: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieStore {
    Chromium,
    Firefox,
}

/// Reads the rows whose host passes `keep_host`; other rows never leave SQLite's page cache.
pub fn read_chromium_cookies(
    path: &Path,
    keep_host: impl Fn(&str) -> bool,
) -> Result<ChromiumCookies> {
    read_database(path, MAX_COPY_BYTES, |conn| {
        let known = columns(conn, "cookies")?;
        let column = |name: &'static str| {
            if known.contains(name) { name } else { "NULL" }
        };
        let sql = format!(
            "SELECT host_key AS host, name, path, value, encrypted_value, expires_utc,
                    {} AS secure, {} AS http_only, {} AS same_site, {} AS priority,
                    {} AS site, {} AS ancestor
             FROM cookies ORDER BY rowid",
            column("is_secure"),
            column("is_httponly"),
            column("samesite"),
            column("priority"),
            column("top_frame_site_key"),
            column("has_cross_site_ancestor"),
        );
        let has_site = known.contains("top_frame_site_key");
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        let mut cookies = Vec::new();
        while let Some(row) = rows.next()? {
            let Some(host) = text(row, "host")?.filter(|host| keep_host(host)) else {
                continue;
            };
            cookies.push(ChromiumCookie {
                host,
                name: text(row, "name")?.unwrap_or_default(),
                path: text(row, "path")?.unwrap_or_default(),
                value: Secret(bytes(row, "value")?),
                encrypted_value: Secret(bytes(row, "encrypted_value")?),
                expires_utc: integer(row, "expires_utc")?.unwrap_or(0),
                secure: flag(row, "secure")? == Some(true),
                http_only: flag(row, "http_only")? == Some(true),
                same_site: integer(row, "same_site")?.unwrap_or(-1),
                priority: integer(row, "priority")?.unwrap_or(1),
                partition: chromium_partition(row, has_site)?,
            });
        }
        let schema_version = conn
            .query_row(
                "SELECT CAST(value AS INTEGER) FROM meta WHERE key = 'version'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .ok()
            .filter(|version| *version > 0);
        Ok(ChromiumCookies {
            schema_version,
            cookies,
        })
    })
}

pub fn read_firefox_cookies(
    path: &Path,
    keep_host: impl Fn(&str) -> bool,
) -> Result<Vec<FirefoxCookie>> {
    read_database(path, MAX_COPY_BYTES, |conn| {
        let known = columns(conn, "moz_cookies")?;
        let sql = format!(
            "SELECT host, name, path, value, isSecure, isHttpOnly, sameSite, {} AS origin,
                    {} AS partitioned, {} / 1000.0 AS expiry FROM moz_cookies",
            or(&known, "originAttributes", "NULL"),
            or(&known, "isPartitionedAttributeSet", "0"),
            firefox_expiry_ms(conn)?,
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        let mut cookies = Vec::new();
        while let Some(row) = rows.next()? {
            let Some(host) = text(row, "host")?.filter(|host| keep_host(host)) else {
                continue;
            };
            cookies.push(FirefoxCookie {
                host,
                name: text(row, "name")?.unwrap_or_default(),
                path: text(row, "path")?.unwrap_or_default(),
                value: Secret(text(row, "value")?.unwrap_or_default()),
                expiry: number(row, "expiry")?.unwrap_or(0.0),
                secure: flag(row, "isSecure")? == Some(true),
                http_only: flag(row, "isHttpOnly")? == Some(true),
                same_site: integer(row, "sameSite")?.unwrap_or(-1),
                partition_key: firefox_partition_key(row)?,
                partitioned_attribute: flag(row, "partitioned")?,
            });
        }
        Ok(cookies)
    })
}

/// When this profile last wrote a cookie Orca could import for `site`, in epoch milliseconds.
pub fn newest_importable_cookie_at(
    path: &Path,
    store: CookieStore,
    site: &str,
    now_ms: i64,
) -> Result<Option<i64>> {
    read_database(path, MAX_COPY_BYTES, |conn| match store {
        CookieStore::Chromium => newest_chromium(conn, site, now_ms),
        CookieStore::Firefox => newest_firefox(conn, site, now_ms),
    })
}

fn newest_chromium(conn: &Connection, site: &str, now_ms: i64) -> Result<Option<i64>> {
    let known = columns(conn, "cookies")?;
    let session = if known.contains("has_expires") {
        "has_expires = 0"
    } else {
        "expires_utc = 0"
    };
    let has_site = known.contains("top_frame_site_key");
    // Replaced cookies can keep creation_utc while bumping last_update_utc. App-bound (v20) rows
    // cannot be decrypted, so they would import nothing.
    let sql = format!(
        "SELECT host_key AS host, {name} AS name, {secure} AS secure, {site} AS site,
                {ancestor} AS ancestor, max(creation_utc, COALESCE({updated}, 0)) AS fresh
         FROM cookies WHERE {filter} AND ({session} OR expires_utc > ?3)
           AND COALESCE(substr(encrypted_value, 1, 3), X'') != CAST('v20' AS BLOB)
         ORDER BY fresh DESC",
        name = or(&known, "name", "''"),
        // Stores too old to have the column also predate partitioned cookies.
        secure = or(&known, "is_secure", "1"),
        site = or(&known, "top_frame_site_key", "NULL"),
        ancestor = or(&known, "has_cross_site_ancestor", "NULL"),
        updated = or(&known, "last_update_utc", "0"),
        filter = HOST_FILTER.replace("host ", "host_key "),
    );
    let now_us = now_ms
        .saturating_mul(1000)
        .saturating_add(CHROMIUM_EPOCH_OFFSET_US);
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query((site, subdomain_pattern(site), now_us))?;
    while let Some(row) = rows.next()? {
        let importable = match chromium_partition(row, has_site)? {
            Partition::Unpartitioned => true,
            Partition::Partitioned { .. } => flag(row, "secure")? == Some(true),
            Partition::Unreadable => false,
        };
        let fresh = integer(row, "fresh")?.unwrap_or(0) - CHROMIUM_EPOCH_OFFSET_US;
        if importable && fresh > 0 && !is_google_device_bound(row)? {
            return Ok(Some(fresh / 1000));
        }
    }
    Ok(None)
}

fn newest_firefox(conn: &Connection, site: &str, now_ms: i64) -> Result<Option<i64>> {
    let known = columns(conn, "moz_cookies")?;
    let sql = format!(
        "SELECT host, name, isSecure AS secure, {origin} AS origin, {partitioned} AS partitioned,
                max(creationTime, COALESCE({updated}, 0)) AS fresh
         FROM moz_cookies WHERE {HOST_FILTER} AND {expiry} > ?3 ORDER BY fresh DESC",
        origin = or(&known, "originAttributes", "NULL"),
        partitioned = or(&known, "isPartitionedAttributeSet", "0"),
        updated = or(&known, "updateTime", "0"),
        expiry = firefox_expiry_ms(conn)?,
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query((site, subdomain_pattern(site), now_ms))?;
    while let Some(row) = rows.next()? {
        let importable = match (firefox_partition_key(row)?, flag(row, "partitioned")?) {
            (Some(key), Some(partitioned)) if key.is_empty() => !partitioned,
            (Some(key), Some(_)) => {
                flag(row, "secure")? == Some(true) && is_storable_firefox_partition(&key)
            }
            _ => false,
        };
        let fresh = integer(row, "fresh")?.unwrap_or(0);
        if importable && fresh > 0 && !is_google_device_bound(row)? {
            return Ok(Some(fresh / 1000));
        }
    }
    Ok(None)
}

fn or(
    known: &std::collections::HashSet<String>,
    column: &'static str,
    fallback: &'static str,
) -> &'static str {
    if known.contains(column) {
        column
    } else {
        fallback
    }
}

/// Firefox 142 (schema 16) began storing expiry in milliseconds; older schemas use seconds.
fn firefox_expiry_ms(conn: &Connection) -> Result<&'static str> {
    let schema: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    Ok(if schema >= 16 {
        "expiry"
    } else {
        "(expiry * 1000)"
    })
}

fn subdomain_pattern(site: &str) -> String {
    let mut pattern = String::from("%.");
    for c in site.chars() {
        if matches!(c, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern
}

fn flag(row: &Row<'_>, column: &str) -> rusqlite::Result<Option<bool>> {
    Ok(match row.get_ref(column)? {
        ValueRef::Integer(0) => Some(false),
        ValueRef::Integer(1) => Some(true),
        _ => None,
    })
}

/// Reads the `site` and `ancestor` columns; a partitioned cookie needs both.
fn chromium_partition(row: &Row<'_>, has_site_column: bool) -> rusqlite::Result<Partition> {
    if !has_site_column {
        return Ok(Partition::Unpartitioned);
    }
    let site = text(row, "site")?;
    if site.as_deref() == Some("") {
        return Ok(Partition::Unpartitioned);
    }
    Ok(
        match (
            site.and_then(|site| partition_site(&site)),
            flag(row, "ancestor")?,
        ) {
            (Some(top_level_site), Some(has_cross_site_ancestor)) => Partition::Partitioned {
                top_level_site,
                has_cross_site_ancestor,
            },
            _ => Partition::Unreadable,
        },
    )
}

/// Accepts only a bare http(s) origin without a port, which is what Chromium stores.
fn partition_site(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    let bare = matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.path() == "/"
        && url.query().is_none_or(str::is_empty)
        && url.fragment().is_none_or(str::is_empty);
    bare.then(|| url.origin().ascii_serialization())
}

/// Reads `origin`, e.g. `^userContextId=2&partitionKey=%28https%2Cexample.com%29`. `None` means
/// an isolated context; an empty key means the default, unpartitioned context.
fn firefox_partition_key(row: &Row<'_>) -> rusqlite::Result<Option<String>> {
    let suffix = match row.get_ref("origin")? {
        ValueRef::Null => return Ok(Some(String::new())),
        ValueRef::Text(b"") => return Ok(Some(String::new())),
        ValueRef::Text([b'^', rest @ ..]) => rest,
        _ => return Ok(None),
    };
    let mut partition_key = String::new();
    for (key, value) in url::form_urlencoded::parse(suffix) {
        if key == "partitionKey" {
            partition_key = value.into_owned();
        } else if !matches!(&*value, "" | "0") {
            return Ok(None);
        }
    }
    Ok(Some(partition_key))
}

/// `(scheme,baseDomain[,port][,f])`. Chromium's partition site has no port, so ported keys collide.
fn is_storable_firefox_partition(key: &str) -> bool {
    // Firefox stores the ':' of IPv6 hosts as '+'.
    let key = key.replace('+', ":");
    let Some(inner) = key.strip_prefix('(').and_then(|key| key.strip_suffix(')')) else {
        return false;
    };
    let parts: Vec<&str> = inner.split(',').collect();
    matches!(parts[..], [_, _] | [_, _, "f"])
        && !inner.contains(['(', ')'])
        && partition_site(&format!("{}://{}/", parts[0], parts[1])).is_some()
}

/// Google binds these to one device, so a copied value only breaks the session.
fn is_google_device_bound(row: &Row<'_>) -> rusqlite::Result<bool> {
    let name = text(row, "name")?.unwrap_or_default();
    if !matches!(
        name.as_str(),
        "SIDCC" | "__Secure-1PSIDCC" | "__Secure-3PSIDCC" | "__Secure-STRP" | "AEC"
    ) {
        return Ok(false);
    }
    let host = text(row, "host")?.unwrap_or_default().to_ascii_lowercase();
    Ok(host == "google.com" || host.ends_with(".google.com"))
}
