use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use base64::{Engine, prelude::BASE64_STANDARD};
use serde_json::Value;

use crate::npmrc;
use crate::project::{Caches, Status};

fn status(missing: Vec<String>) -> Status {
    if missing.is_empty() { Status::Ready } else { Status::Missing(missing) }
}

fn installed(dir: &Path, version: &str) -> bool {
    fs::read(dir.join("package.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .is_some_and(|v| v["version"] == version)
}

/// npm's `os` and `cpu` lists: plain names allow, `!` names forbid.
fn allows(list: &Value, ours: &str) -> bool {
    let names: Vec<&str> = match list {
        Value::String(s) => vec![s],
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        _ => return true,
    };
    if names.contains(&"none") || names.iter().any(|n| n.strip_prefix('!') == Some(ours)) {
        return false;
    }
    let mut allowed = names.iter().filter(|n| !n.starts_with('!')).peekable();
    allowed.peek().is_none() || allowed.any(|n| *n == ours || *n == "any")
}

fn for_this_machine(meta: &Value) -> bool {
    let cpu = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "ia32",
        other => other,
    };
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    };
    let libc = if cfg!(target_env = "musl") { "musl" } else { "glibc" };
    allows(&meta["os"], os) && allows(&meta["cpu"], cpu) && (os != "linux" || allows(&meta["libc"], libc))
}

/// npm stores each tarball under its own hash.
fn in_npm_cache(cache: &Path, integrity: &str) -> bool {
    integrity.split_whitespace().any(|one| {
        let Some((algo, b64)) = one.split_once('-') else { return false };
        let Ok(raw) = BASE64_STANDARD.decode(b64) else { return false };
        let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        hex.len() > 4 && cache.join("_cacache/content-v2").join(algo).join(&hex[..2]).join(&hex[2..4]).join(&hex[4..]).exists()
    })
}

/// (name@version, download address) of everything `npm ci` could not get offline.
pub fn npm_missing(dir: &Path, caches: &Caches) -> Result<Vec<(String, Option<String>)>> {
    let lock: Value = serde_json::from_slice(&fs::read(dir.join("package-lock.json"))?).context("cannot read package-lock.json")?;
    let packages = lock["packages"].as_object().context("package-lock.json is in an old format: run `npm install` with a current npm")?;
    let cache = npmrc::for_project(dir, &caches.npm);
    let mut missing = Vec::new();
    for (path, meta) in packages {
        let Some((_, name)) = path.rsplit_once("node_modules/") else { continue };
        if meta["link"] == true || meta["inBundle"] == true || !for_this_machine(meta) {
            continue;
        }
        let version = meta["version"].as_str().unwrap_or("");
        // Part of an optional package for another platform. The ones for this machine name their `os`.
        if meta["optional"] == true && meta["os"].is_null() && meta["cpu"].is_null() {
            continue;
        }
        let cached = meta["integrity"].as_str().is_some_and(|i| in_npm_cache(&cache, i));
        if !cached && !installed(&dir.join(path), version) {
            // An alias sits in a folder with another name.
            let name = meta["name"].as_str().unwrap_or(name);
            missing.push((format!("{name}@{version}"), meta["resolved"].as_str().map(String::from)));
        }
    }
    Ok(missing)
}

pub fn npm(dir: &Path, caches: &Caches) -> Result<Status> {
    Ok(status(npm_missing(dir, caches)?.into_iter().map(|m| m.0).collect()))
}

pub fn bun(dir: &Path, caches: &Caches) -> Result<Status> {
    let text = fs::read_to_string(dir.join("bun.lock"))?;
    let lock: Value = serde_json::from_str(&strip_trailing_commas(&text)).context("cannot read bun.lock")?;
    let mut missing = Vec::new();
    for key in bun_needed(&lock) {
        let entry = &lock["packages"][key];
        let Some(id) = entry[0].as_str() else { continue };
        let Some(at) = id.rfind('@').filter(|n| *n > 0) else { continue };
        let (name, version) = (&id[..at], &id[at + 1..]);
        // Workspace members and local folders are already here.
        if ["workspace:", "file:", "link:", "root:"].iter().any(|p| version.starts_with(p)) {
            continue;
        }
        let modules = dir.join("node_modules");
        let here = installed(&modules.join(nested(key)), version)
            || installed(&modules.join(name), version)
            || modules.join(".bun").join(id.replace('/', "+")).exists();
        if !here && !in_bun_cache(&caches.bun, name, version) {
            missing.push(id.to_string());
        }
    }
    missing.dedup();
    Ok(status(missing))
}

fn bun_meta(entry: &Value) -> &Value {
    entry.as_array().into_iter().flatten().find(|v| v.is_object()).unwrap_or(&Value::Null)
}

/// Keys of the packages this machine installs. Follows dependencies from the workspaces,
/// because a package for another platform brings its own dependencies into the lockfile.
fn bun_needed(lock: &Value) -> Vec<&str> {
    let Some(packages) = lock["packages"].as_object() else { return vec![] };
    let names = |v: &'_ Value| -> Vec<String> {
        ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies"]
            .iter()
            .filter_map(|k| v[*k].as_object())
            .flat_map(|o| o.keys().cloned())
            .collect()
    };
    let mut todo: Vec<(String, String)> = Vec::new();
    for w in lock["workspaces"].as_object().into_iter().flatten().map(|w| w.1) {
        let from = w["name"].as_str().unwrap_or("");
        todo.extend(names(w).into_iter().map(|n| (from.to_string(), n)));
    }
    let mut seen = std::collections::BTreeSet::new();
    while let Some((from, name)) = todo.pop() {
        // Look beside the package first, then outward, as Node does.
        let mut scope = from.as_str();
        let found = loop {
            let key = if scope.is_empty() { name.clone() } else { format!("{scope}/{name}") };
            if let Some((key, entry)) = packages.get_key_value(&key) {
                break Some((key, entry));
            }
            if scope.is_empty() {
                break None;
            }
            scope = scope.rsplit_once('/').map_or("", |s| s.0);
        };
        if let Some((key, entry)) = found
            && for_this_machine(bun_meta(entry))
            // A bundled package arrives inside its parent, with everything it needs.
            && bun_meta(entry)["bundled"] != true
            && seen.insert(key.as_str())
        {
            todo.extend(names(bun_meta(entry)).into_iter().map(|n| (key.clone(), n)));
        }
    }
    seen.into_iter().collect()
}

/// `a/@s/b` in bun.lock means `a/node_modules/@s/b`.
fn nested(key: &str) -> PathBuf {
    let mut out = String::new();
    let mut scope = false;
    for part in key.split('/') {
        if !out.is_empty() {
            out.push_str(if scope { "/" } else { "/node_modules/" });
        }
        out.push_str(part);
        scope = part.starts_with('@');
    }
    out.into()
}

fn in_bun_cache(cache: &Path, name: &str, version: &str) -> bool {
    let full = cache.join(format!("{name}@{version}"));
    let (Some(dir), Some(prefix)) = (full.parent(), full.file_name().and_then(|n| n.to_str())) else { return false };
    fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
        e.file_name().to_str().and_then(|n| n.strip_prefix(prefix)).is_some_and(|rest| rest.is_empty() || rest.starts_with("@@"))
    })
}

fn strip_trailing_commas(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut quoted, mut escaped) = (false, false);
    for c in text.chars() {
        if quoted {
            quoted = escaped || c != '"';
            escaped = c == '\\' && !escaped;
        } else if c == '"' {
            quoted = true;
        } else if c == '}' || c == ']' {
            let kept = out.trim_end().len();
            if out[..kept].ends_with(',') {
                out.replace_range(kept - 1..kept, "");
            }
        }
        out.push(c);
    }
    out
}

pub fn pnpm(dir: &Path) -> Result<Status> {
    let Ok(have) = fs::read(dir.join("node_modules/.pnpm/lock.yaml")) else {
        return Ok(Status::Missing(vec!["packages are not installed".into()]));
    };
    // git on Windows may give the lockfile other line endings than pnpm wrote.
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
    Ok(if text(have) == text(fs::read(dir.join("pnpm-lock.yaml"))?) {
        Status::Ready
    } else {
        Status::Unsure("installed packages do not match pnpm-lock.yaml: run `pnpm install`".into())
    })
}

pub fn yarn(dir: &Path) -> Result<Status> {
    Ok(if dir.join("node_modules").exists() || dir.join(".pnp.cjs").exists() {
        Status::Unsure("packages are installed, but beforecut cannot check yarn.lock".into())
    } else {
        Status::Missing(vec!["packages are not installed".into()])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn platform_lists() {
        assert!(allows(&Value::Null, "linux"));
        assert!(allows(&json!(["darwin", "linux"]), "linux"));
        assert!(!allows(&json!(["win32"]), "linux"));
        assert!(!allows(&json!(["!linux"]), "linux"));
        assert!(allows(&json!(["!win32"]), "linux"));
        assert!(!allows(&json!("none"), "linux"));
        assert!(allows(&json!(["win32"]), "win32") && !allows(&json!(["darwin", "linux"]), "win32"));
    }

    #[test]
    fn this_machine_goes_by_the_names_npm_uses() {
        let ours = if cfg!(windows) { "win32" } else if cfg!(target_os = "macos") { "darwin" } else { "linux" };
        let others = ["win32", "darwin", "linux"].into_iter().filter(|o| *o != ours);
        assert!(for_this_machine(&json!({ "os": [ours] })));
        assert!(others.clone().all(|o| !for_this_machine(&json!({ "os": [o] }))));
        assert!(!for_this_machine(&json!({ "os": [ours], "cpu": ["mips"] })));
        assert!(!for_this_machine(&json!({ "os": others.collect::<Vec<_>>() })));
    }

    #[test]
    fn bun_paths_and_commas() {
        assert_eq!(nested("a/@s/b/c"), PathBuf::from("a/node_modules/@s/b/node_modules/c"));
        assert_eq!(nested("@s/b"), PathBuf::from("@s/b"));
        assert_eq!(strip_trailing_commas(r#"{"a": ["x,]", 1, ], }"#), r#"{"a": ["x,]", 1 ] }"#);
    }
}
