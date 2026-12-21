//! File listing, reading, stat, search, and mutation RPC handlers.

use std::cmp::Ordering;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use orca_fs::ops::path_guard::{ResolveOptions, WorkspacePathGuard};
use orca_fs::search::{
    QuickOpenIndex, QuickOpenListOptions, SearchOptions, list_quick_open_files_with_rg,
    run_text_search_with_rg,
};
use orca_rpc::RpcError;
use serde::Serialize;
use serde_json::{Value, json};

use crate::error::{from_io_error, from_search_error, invalid_argument, not_implemented};
use crate::selector::{optional_str, required_str, resolve_workspace};
use crate::{Deps, MethodRouter};

const MOBILE_FILE_READ_MAX_BYTES: usize = 512 * 1024;
const MAX_CHUNK_LENGTH: usize = 1024 * 1024;
const MOBILE_FILE_LIST_LIMIT: usize = 20_000;
const DEFAULT_READ_DIR_LIMIT: usize = 5_000;
const PATH_EXISTENCE_BATCH_MAX: usize = 200;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DirEntryWire {
    name: String,
    is_directory: bool,
    is_symlink: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DirEntryPageWire {
    entries: Vec<DirEntryWire>,
    total: usize,
    has_more: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListedFileWire {
    relative_path: String,
    basename: String,
    kind: &'static str,
}

fn is_binary_extension(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    const EXTS: &[&str] = &[
        ".png", ".jpg", ".jpeg", ".gif", ".webp", ".ico", ".bmp", ".tiff", ".pdf", ".zip", ".gz",
        ".tar", ".7z", ".rar", ".wasm", ".exe", ".dll", ".dylib", ".so", ".a", ".o", ".mp3",
        ".mp4", ".mov", ".wav", ".ogg", ".woff", ".woff2", ".ttf", ".otf", ".db", ".sqlite",
    ];
    EXTS.iter().any(|ext| lower.ends_with(ext))
}

fn has_nul_byte(bytes: &[u8]) -> bool {
    let check_len = bytes.len().min(8192);
    bytes[..check_len].contains(&0)
}

fn validate_relative_path(rel: &str, allow_empty: bool) -> Result<PathBuf, RpcError> {
    if rel.contains('\0') {
        return Err(invalid_argument("invalid_relative_path"));
    }
    if rel.is_empty() {
        return if allow_empty {
            Ok(PathBuf::new())
        } else {
            Err(invalid_argument("Missing relative path"))
        };
    }
    let normalized = rel.replace('\\', "/");
    let path = Path::new(&normalized);
    if path.is_absolute() || normalized.starts_with('/') {
        return Err(invalid_argument("invalid_relative_path"));
    }
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(invalid_argument("invalid_relative_path"));
            }
        }
    }
    if out.as_os_str().is_empty() && !allow_empty {
        return Err(invalid_argument("invalid_relative_path"));
    }
    Ok(out)
}

fn safe_join_existing(root: &Path, rel: &str, allow_empty: bool) -> Result<PathBuf, RpcError> {
    let clean = validate_relative_path(rel, allow_empty)?;
    let canon_root = fs::canonicalize(root).map_err(from_io_error)?;
    let joined = if clean.as_os_str().is_empty() {
        canon_root.clone()
    } else {
        fs::canonicalize(canon_root.join(&clean)).map_err(from_io_error)?
    };
    if !joined.starts_with(&canon_root) {
        return Err(invalid_argument("invalid_relative_path"));
    }
    Ok(joined)
}

fn safe_join_new(root: &Path, rel: &str) -> Result<PathBuf, RpcError> {
    let clean = validate_relative_path(rel, false)?;
    let guard = WorkspacePathGuard::new(root);
    let canon_root = guard
        .primary_canonical_root()
        .ok_or_else(|| invalid_argument("invalid_relative_path"))?;
    let candidate = canon_root.join(&clean);
    let preserved = guard
        .resolve(
            &candidate,
            ResolveOptions {
                preserve_symlink: true,
            },
        )
        .map_err(|_| invalid_argument("invalid_relative_path"))?;
    if let Ok(meta) = fs::symlink_metadata(&preserved)
        && meta.file_type().is_symlink()
    {
        return Err(invalid_argument("invalid_relative_path"));
    }
    guard
        .resolve(&preserved, ResolveOptions::default())
        .map_err(|_| invalid_argument("invalid_relative_path"))
}

fn compare_natural(a: &str, b: &str) -> Ordering {
    let (mut ia, mut ib) = (0usize, 0usize);
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    while ia < ab.len() && ib < bb.len() {
        let (ca, cb) = (ab[ia], bb[ib]);
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let sa = ia;
            while ia < ab.len() && ab[ia].is_ascii_digit() {
                ia += 1;
            }
            let sb = ib;
            while ib < bb.len() && bb[ib].is_ascii_digit() {
                ib += 1;
            }
            let na = &ab[sa..ia];
            let nb = &bb[sb..ib];
            let ta = na
                .iter()
                .position(|&c| c != b'0')
                .map_or(&[][..], |i| &na[i..]);
            let tb = nb
                .iter()
                .position(|&c| c != b'0')
                .map_or(&[][..], |i| &nb[i..]);
            match ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb)) {
                Ordering::Equal => continue,
                ord => return ord,
            }
        }
        match ca
            .to_ascii_lowercase()
            .cmp(&cb.to_ascii_lowercase())
            .then_with(|| ca.cmp(&cb))
        {
            Ordering::Equal => {
                ia += 1;
                ib += 1;
            }
            ord => return ord,
        }
    }
    ab.len().cmp(&bb.len()).then_with(|| a.cmp(b))
}

fn compare_dir_entries(a: &DirEntryWire, b: &DirEntryWire) -> Ordering {
    match (a.is_directory, b.is_directory) {
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => compare_natural(&a.name, &b.name),
    }
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    if max_bytes >= s.len() {
        return s.len();
    }
    let mut i = max_bytes;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn system_time_ms(t: Result<std::time::SystemTime, std::io::Error>) -> u64 {
    t.ok()
        .and_then(|st| st.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64)
}

#[cfg(unix)]
fn file_mode(meta: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode()
}

#[cfg(not(unix))]
fn file_mode(meta: &fs::Metadata) -> u32 {
    if meta.permissions().readonly() {
        0o444
    } else {
        0o644
    }
}

fn walk_files_fallback(root: &Path, limit: usize) -> Result<Vec<String>, std::io::Error> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if out.len() >= limit {
            break;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if out.len() >= limit {
                break;
            }
            let name = entry.file_name();
            if name == ".git" || name == "node_modules" {
                continue;
            }
            let path = entry.path();
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file()
                && let Ok(rel) = path.strip_prefix(root)
            {
                let rel_str = rel
                    .components()
                    .filter_map(|c| match c {
                        Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("/");
                out.push(rel_str);
            }
        }
    }
    Ok(out)
}

async fn list_workspace_files(
    root: &Path,
    rg_path: Option<&Path>,
    limit: usize,
) -> Result<Vec<String>, RpcError> {
    let opts = QuickOpenListOptions {
        root_path: root.to_path_buf(),
        exclude_paths: Vec::new(),
        max_results: Some(limit),
        max_serialized_bytes: None,
        include_ignored: None,
        follow_symlinks: false,
    };
    let rg = rg_path.unwrap_or_else(|| Path::new("rg"));
    match list_quick_open_files_with_rg(rg, &opts, None).await {
        Ok(paths) => Ok(paths),
        Err(orca_fs::search::SearchError::Unavailable)
        | Err(orca_fs::search::SearchError::LaunchFailure(_)) => {
            let root = root.to_path_buf();
            tokio::task::spawn_blocking(move || walk_files_fallback(&root, limit))
                .await
                .map_err(|e| RpcError::new("runtime_error", e.to_string()))?
                .map_err(from_io_error)
        }
        Err(err) => Err(from_search_error(err)),
    }
}

fn to_listed_file(rel: String) -> ListedFileWire {
    let basename = rel.rsplit('/').next().unwrap_or(&rel).to_owned();
    let kind = if is_binary_extension(&rel) {
        "binary"
    } else {
        "text"
    };
    ListedFileWire {
        relative_path: rel,
        basename,
        kind,
    }
}

pub fn register(router: &mut MethodRouter, deps: &Deps) {
    let catalog = deps.catalog.clone();
    let rg_path = deps.ripgrep_path.clone();
    router.insert(
        "files.list",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            let rg_path = rg_path.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                let mut paths =
                    list_workspace_files(&ws.path, rg_path.as_deref(), MOBILE_FILE_LIST_LIMIT + 1)
                        .await?;
                let total_count = paths.len();
                let truncated = total_count > MOBILE_FILE_LIST_LIMIT;
                paths.sort();
                paths.truncate(MOBILE_FILE_LIST_LIMIT);
                let files: Vec<ListedFileWire> = paths.into_iter().map(to_listed_file).collect();
                Ok(json!({
                    "worktree": ws.id,
                    "rootPath": ws.path.to_string_lossy(),
                    "files": files,
                    "totalCount": total_count,
                    "truncated": truncated,
                }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    let rg_path = deps.ripgrep_path.clone();
    router.insert(
        "files.searchPaths",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            let rg_path = rg_path.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                let query = optional_str(&params, "query").unwrap_or("");
                let limit = params
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize)
                    .unwrap_or(16)
                    .clamp(1, 32);
                let mut all =
                    list_workspace_files(&ws.path, rg_path.as_deref(), MOBILE_FILE_LIST_LIMIT + 1)
                        .await?;
                let inv_truncated = all.len() > MOBILE_FILE_LIST_LIMIT;
                all.sort();
                all.truncate(MOBILE_FILE_LIST_LIMIT);
                let matched: Vec<String> = if query.trim().is_empty() {
                    all.into_iter().take(limit).collect()
                } else {
                    let mut index = QuickOpenIndex::new(all);
                    index
                        .search(query, limit)
                        .into_iter()
                        .map(str::to_owned)
                        .collect()
                };
                let total_count = matched.len();
                let files: Vec<ListedFileWire> = matched.into_iter().map(to_listed_file).collect();
                Ok(json!({
                    "worktree": ws.id,
                    "rootPath": ws.path.to_string_lossy(),
                    "files": files,
                    "totalCount": total_count,
                    "truncated": inv_truncated,
                }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    let rg_path = deps.ripgrep_path.clone();
    router.insert(
        "files.search",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            let rg_path = rg_path.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                let query = required_str(&params, "query", "Missing search query")?;
                let options = SearchOptions {
                    query: query.to_owned(),
                    root_path: ws.path.to_string_lossy().into_owned(),
                    case_sensitive: params.get("caseSensitive").and_then(Value::as_bool),
                    whole_word: params.get("wholeWord").and_then(Value::as_bool),
                    use_regex: params.get("useRegex").and_then(Value::as_bool),
                    include_pattern: optional_str(&params, "includePattern").map(str::to_owned),
                    exclude_pattern: optional_str(&params, "excludePattern").map(str::to_owned),
                    max_results: params
                        .get("maxResults")
                        .and_then(Value::as_u64)
                        .map(|n| n as usize),
                    search_lane: None,
                };
                let rg = rg_path.as_deref().unwrap_or_else(|| Path::new("rg"));
                let root_path = options.root_path.clone();
                let result = run_text_search_with_rg(rg, &options, &root_path, None)
                    .await
                    .map_err(from_search_error)?;
                serde_json::to_value(result)
                    .map_err(|e| RpcError::new("runtime_error", e.to_string()))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "files.readDir",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                let rel = optional_str(&params, "relativePath").unwrap_or("");
                let dir_path = safe_join_existing(&ws.path, rel, true)?;
                let follow_symlinks = params
                    .get("followSymlinks")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let after = params.get("after").and_then(|v| {
                    Some(DirEntryWire {
                        name: v.get("name")?.as_str()?.to_owned(),
                        is_directory: v.get("isDirectory")?.as_bool()?,
                        is_symlink: false,
                    })
                });
                let limit_opt = params
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize);
                let paged = after.is_some() || limit_opt.is_some();
                let entries = tokio::task::spawn_blocking(
                    move || -> Result<Vec<DirEntryWire>, std::io::Error> {
                        let mut out = Vec::new();
                        for item in fs::read_dir(&dir_path)? {
                            let item = item?;
                            let ft = item.file_type()?;
                            let is_symlink = ft.is_symlink();
                            let is_directory = if is_symlink && follow_symlinks {
                                fs::metadata(item.path())
                                    .map(|m| m.is_dir())
                                    .unwrap_or(false)
                            } else {
                                ft.is_dir()
                            };
                            out.push(DirEntryWire {
                                name: item.file_name().to_string_lossy().into_owned(),
                                is_directory,
                                is_symlink,
                            });
                        }
                        out.sort_by(compare_dir_entries);
                        Ok(out)
                    },
                )
                .await
                .map_err(|e| RpcError::new("runtime_error", e.to_string()))?
                .map_err(from_io_error)?;

                if !paged {
                    return serde_json::to_value(entries)
                        .map_err(|e| RpcError::new("runtime_error", e.to_string()));
                }
                let start = after.as_ref().map_or(0, |cursor| {
                    entries.partition_point(|e| compare_dir_entries(e, cursor) != Ordering::Greater)
                });
                let limit = limit_opt.unwrap_or(DEFAULT_READ_DIR_LIMIT);
                let total = entries.len();
                let end = (start + limit).min(total);
                let has_more = end < total;
                let slice = entries.into_iter().skip(start).take(limit).collect();
                serde_json::to_value(DirEntryPageWire {
                    entries: slice,
                    total,
                    has_more,
                })
                .map_err(|e| RpcError::new("runtime_error", e.to_string()))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "files.read",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                let rel = required_str(&params, "relativePath", "Missing relative path")?;
                if is_binary_extension(rel) {
                    return Err(RpcError::new("runtime_error", "binary_file"));
                }
                let full = safe_join_existing(&ws.path, rel, false)?;
                let (content, truncated, byte_length) = tokio::task::spawn_blocking(move || {
                    let bytes = fs::read(&full)?;
                    if has_nul_byte(&bytes) {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "binary_file",
                        ));
                    }
                    let text = String::from_utf8(bytes).map_err(|_| {
                        std::io::Error::new(std::io::ErrorKind::InvalidData, "binary_file")
                    })?;
                    let byte_length = text.len();
                    if byte_length > MOBILE_FILE_READ_MAX_BYTES {
                        let cut = floor_char_boundary(&text, MOBILE_FILE_READ_MAX_BYTES);
                        Ok((text[..cut].to_owned(), true, byte_length))
                    } else {
                        Ok((text, false, byte_length))
                    }
                })
                .await
                .map_err(|e| RpcError::new("runtime_error", e.to_string()))?
                .map_err(from_io_error)?;
                Ok(json!({
                    "worktree": ws.id,
                    "relativePath": rel,
                    "content": content,
                    "truncated": truncated,
                    "byteLength": byte_length,
                }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "files.readChunk",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                let rel = required_str(&params, "relativePath", "Missing relative path")?;
                let offset = params.get("offset").and_then(Value::as_u64).unwrap_or(0);
                let length = params
                    .get("length")
                    .and_then(Value::as_u64)
                    .unwrap_or(65_536)
                    .min(MAX_CHUNK_LENGTH as u64) as usize;
                let full = safe_join_existing(&ws.path, rel, false)?;
                let (buf, total_size) = tokio::task::spawn_blocking(move || {
                    let mut f = fs::File::open(&full)?;
                    let total = f.metadata()?.len();
                    if offset >= total {
                        return Ok::<_, std::io::Error>((Vec::new(), total));
                    }
                    f.seek(SeekFrom::Start(offset))?;
                    let mut out = vec![0u8; length.min((total - offset) as usize)];
                    let n = f.read(&mut out)?;
                    out.truncate(n);
                    Ok((out, total))
                })
                .await
                .map_err(|e| RpcError::new("runtime_error", e.to_string()))?
                .map_err(from_io_error)?;
                let read_len = buf.len() as u64;
                let eof = offset + read_len >= total_size;
                let content = String::from_utf8_lossy(&buf).into_owned();
                Ok(json!({
                    "content": content,
                    "offset": offset,
                    "length": read_len,
                    "totalSize": total_size,
                    "eof": eof,
                }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "files.stat",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                let rel = optional_str(&params, "relativePath").unwrap_or("");
                let full = safe_join_existing(&ws.path, rel, true)?;
                let meta = fs::metadata(&full).map_err(from_io_error)?;
                Ok(json!({
                    "size": meta.len(),
                    "isDirectory": meta.is_dir(),
                    "mtime": system_time_ms(meta.modified()),
                    "mode": file_mode(&meta),
                    "ctime": system_time_ms(meta.created()),
                }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "files.pathsExist",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                let rel_paths = params
                    .get("relativePaths")
                    .and_then(Value::as_array)
                    .ok_or_else(|| invalid_argument("relativePaths must be an array"))?;
                if rel_paths.len() > PATH_EXISTENCE_BATCH_MAX {
                    return Err(invalid_argument("Too many paths"));
                }
                let mut results = Vec::with_capacity(rel_paths.len());
                for item in rel_paths {
                    let rel = item.as_str().unwrap_or("");
                    let exists = safe_join_existing(&ws.path, rel, false).is_ok();
                    results.push(json!({
                        "relativePath": rel,
                        "exists": exists,
                    }));
                }
                Ok(Value::Array(results))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "files.createFile",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                let rel = required_str(&params, "relativePath", "Missing relative path")?;
                let full = safe_join_new(&ws.path, rel)?;
                if let Some(parent) = full.parent() {
                    fs::create_dir_all(parent).map_err(from_io_error)?;
                }
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&full)
                    .map_err(from_io_error)?;
                file.flush().map_err(from_io_error)?;
                Ok(json!({ "created": true }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "files.createDir",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                let rel = required_str(&params, "relativePath", "Missing relative path")?;
                let full = safe_join_new(&ws.path, rel)?;
                fs::create_dir_all(&full).map_err(from_io_error)?;
                Ok(json!({ "ok": true }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "files.delete",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                let rel = required_str(&params, "relativePath", "Missing relative path")?;
                let full = safe_join_existing(&ws.path, rel, false)?;
                let meta = fs::symlink_metadata(&full).map_err(from_io_error)?;
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    fs::remove_dir_all(&full).map_err(from_io_error)?;
                } else {
                    fs::remove_file(&full).map_err(from_io_error)?;
                }
                Ok(json!({ "ok": true }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "files.rename",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                let old_rel = required_str(&params, "oldRelativePath", "Missing source path")?;
                let new_rel = required_str(&params, "newRelativePath", "Missing destination path")?;
                let src = safe_join_existing(&ws.path, old_rel, false)?;
                let dst = safe_join_new(&ws.path, new_rel)?;
                if fs::symlink_metadata(&dst).is_ok() {
                    return Err(RpcError::new("file_exists", "File already exists"));
                }
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent).map_err(from_io_error)?;
                }
                fs::rename(&src, &dst).map_err(from_io_error)?;
                Ok(json!({ "ok": true }))
            })
        }),
    );

    let catalog = deps.catalog.clone();
    router.insert(
        "files.copy",
        Arc::new(move |params, _caller| {
            let catalog = catalog.clone();
            Box::pin(async move {
                let ws = resolve_workspace(&catalog, &params)?;
                let src_rel = required_str(&params, "sourceRelativePath", "Missing source path")?;
                let dst_rel = required_str(
                    &params,
                    "destinationRelativePath",
                    "Missing destination path",
                )?;
                let src = safe_join_existing(&ws.path, src_rel, false)?;
                let dst = safe_join_new(&ws.path, dst_rel)?;
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent).map_err(from_io_error)?;
                }
                let mut src_file = fs::File::open(&src).map_err(from_io_error)?;
                let mut dst_file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&dst)
                    .map_err(from_io_error)?;
                std::io::copy(&mut src_file, &mut dst_file).map_err(from_io_error)?;
                dst_file.flush().map_err(from_io_error)?;
                Ok(json!({ "ok": true }))
            })
        }),
    );

    // `orca_fs::watch::WatchManager` is merged, but `orca_rpc::Dispatch` has no streaming emit API yet.
    router.insert(
        "files.watch",
        Arc::new(|_params, _caller| {
            Box::pin(async { Err(not_implemented("files.watch", "T25/orca-rpc streaming")) })
        }),
    );
    router.insert(
        "files.unwatch",
        Arc::new(|_params, _caller| {
            Box::pin(async { Err(not_implemented("files.unwatch", "T25/orca-rpc streaming")) })
        }),
    );
}
