use super::*;
use std::{
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Component, Path},
};

pub fn failure(e: io::Error) -> Value {
    let errno = match e.kind() {
        io::ErrorKind::NotFound => "ENOENT",
        io::ErrorKind::AlreadyExists => "EEXIST",
        io::ErrorKind::PermissionDenied => "EACCES",
        io::ErrorKind::InvalidInput => "EINVAL",
        io::ErrorKind::IsADirectory => "EISDIR",
        io::ErrorKind::NotADirectory => "ENOTDIR",
        _ => "EIO",
    };
    json!({"ok":false,"errno":errno,"message":e.to_string()})
}
// src/wsl-guest/commands/wsl-hook-fs-bridge.ts follows symlinks after lexical home checks.
pub fn dispatch(home: &Path, method: &str, p: &Value) -> io::Result<Value> {
    let scoped = |key: &str| -> io::Result<&Path> {
        let path = Path::new(p[key].as_str().ok_or(io::ErrorKind::InvalidInput)?);
        let probe = method == "wslfs.readdir" && path.is_absolute() && home.starts_with(path);
        if !(probe || path.starts_with(home))
            || path.components().any(|c| c == Component::ParentDir)
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(path)
    };
    let mode = || p["mode"].as_u64().map(|n| n as u32 & 0o777);
    if method == "wslfs.rename" {
        fs::rename(scoped("src")?, scoped("dst")?)?;
        return Ok(json!({"ok":true}));
    }
    let path = scoped("path")?;
    match method {
        "wslfs.readFile" => {
            let mut content = String::new();
            fs::File::open(path)?
                .take(orca_wsl::MAX as u64)
                .read_to_string(&mut content)?;
            let result = json!({"ok":true,"content":content});
            if serde_json::to_vec(&result)?.len() > orca_wsl::MAX - 1024 {
                return Ok(json!({"ok":false,"errno":"EFBIG","message":"File too large"}));
            }
            return Ok(result);
        }
        "wslfs.writeFile" => {
            let content = p["content"].as_str().ok_or(io::ErrorKind::InvalidInput)?;
            fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(mode().unwrap_or(0o600))
                .open(path)?
                .write_all(content.as_bytes())?
        }
        "wslfs.stat" => return Ok(json!({"ok":true,"mode":fs::metadata(path)?.mode()})),
        "wslfs.mkdir" => fs::create_dir(path)?,
        "wslfs.unlink" => fs::remove_file(path)?,
        "wslfs.chmod" => fs::set_permissions(
            path,
            fs::Permissions::from_mode(mode().ok_or(io::ErrorKind::InvalidInput)?),
        )?,
        "wslfs.readdir" => {
            let entries = fs::read_dir(path)?
                .map(|e| Ok(json!({"filename":e?.file_name().to_string_lossy()})))
                .collect::<io::Result<Vec<_>>>()?;
            return Ok(json!({"ok":true,"entries":entries}));
        }
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    }
    Ok(json!({"ok":true}))
}

// src/wsl-guest/commands/preflight-handler.ts:48-111
pub fn detect_agents(params: &Value) -> Value {
    let path = env::var_os("PATH").unwrap_or_default();
    let available = |cmd: &Value| {
        cmd.as_str().is_some_and(|name| {
            !name.contains('/')
                && env::split_paths(&path).any(|dir| {
                    dir.join(name)
                        .metadata()
                        .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
                })
        })
    };
    let mut agents = Vec::new();
    for command in params["commands"].as_array().into_iter().flatten() {
        if let Some(id) = command["id"].as_str()
            && !agents.contains(&id)
            && !command["unsupportedRuntimes"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|v| v == "linux" || v == "wsl")
            && available(&command["cmd"])
            && command["requiredCommands"]
                .as_array()
                .into_iter()
                .flatten()
                .all(available)
        {
            agents.push(id)
        }
    }
    json!({"agents":agents})
}

fn publish(path: &Path, source: &str) -> io::Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == source.len() as u64)
        && fs::read(path).is_ok_and(|v| v == source.as_bytes())
    {
        return Ok(());
    }
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".install-{}", std::process::id()));
    let mut out = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = out
        .write_all(source.as_bytes())
        .and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

// src/wsl-guest/plugins/installation/wsl-install-plugins-handler.ts:116-151
pub fn plugins(root: &Path, p: &Value) -> io::Result<Value> {
    let mut installed = json!({"opencodeStartupPrompt":false,"opencode":false,"opencode2":false,"pi":false,"omp":false,"primeAgent":false});
    let mut dirs = json!({});
    if p.as_object().is_none_or(|obj| {
        obj.values()
            .any(|v| v.as_str().is_some_and(|s| s.len() > 256 * 1024))
    }) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    for agent in ["opencode", "opencode2"] {
        let dir = root.join(agent);
        let plugins = dir.join("plugins");
        if let Some(src) = p[format!("{agent}PluginSource")].as_str() {
            publish(
                &plugins.join(format!("orca-{agent}-status-tui/tui.js")),
                src,
            )?;
            publish(&plugins.join(format!("orca-{agent}-status.js")), src)?;
            installed[agent] = true.into();
            dirs[agent] = json!(dir);
        }
        if let Some(src) = p["opencodeStartupPromptSource"].as_str() {
            publish(&plugins.join("orca-opencode-startup-prompt/tui.js"), src)?;
            installed["opencodeStartupPrompt"] = true.into();
            dirs[agent] = json!(dir);
        }
    }
    for agent in ["pi", "omp", "primeAgent"] {
        if let Some(source) = p[format!("{agent}ExtensionSource")].as_str() {
            let dir = root.join(agent);
            let file = dir.join("extensions/orca-agent-status.ts");
            publish(&file, source)?;
            installed[agent] = true.into();
            if p["launchKind"] == agent {
                dirs[agent] = if agent == "omp" {
                    json!(file)
                } else {
                    json!(dir)
                };
            }
        }
    }
    Ok(json!({"installed":installed,"overlayDirs":dirs}))
}
