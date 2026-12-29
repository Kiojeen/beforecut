//! Where npm keeps its cache. Read from its settings files, because npm itself may go online when it runs.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

pub type Env<'a> = &'a dyn Fn(&str) -> Option<OsString>;

/// The environment comes first, then the settings files of the user and of npm itself, then the default.
pub fn cache(home: &Path, env: Env) -> PathBuf {
    if let Some(dir) = setting("cache", env) {
        return dir;
    }
    let user = setting("userconfig", env).unwrap_or_else(|| home.join(".npmrc"));
    let mut files = vec![user];
    files.extend(setting("globalconfig", env));
    files.extend(setting("prefix", env).map(|p| p.join("etc/npmrc")));
    if cfg!(windows) {
        files.extend(env("APPDATA").map(|a| PathBuf::from(a).join("npm/etc/npmrc")));
    }
    // Next to node, or one up from its `bin`.
    let node = if cfg!(windows) { "node.exe" } else { "node" };
    let path = env("PATH").unwrap_or_default();
    if let Some(real) = std::env::split_paths(&path).map(|p| p.join(node)).find_map(|n| n.canonicalize().ok()) {
        files.extend(real.ancestors().nth(if cfg!(windows) { 1 } else { 2 }).map(|p| p.join("etc/npmrc")));
    }
    files.iter().find_map(|f| cache_in(f, home, env)).unwrap_or_else(|| match env("LOCALAPPDATA") {
        Some(local) if cfg!(windows) && !local.is_empty() => PathBuf::from(local).join("npm-cache"),
        _ if cfg!(windows) => home.join("npm-cache"),
        _ => home.join(".npm"),
    })
}

/// A project may have its own `.npmrc`. It wins over everything but the environment.
pub fn for_project(dir: &Path, usual: &Path) -> PathBuf {
    let env = |name: &str| std::env::var_os(name);
    if setting("cache", &env).is_some() {
        return usual.to_path_buf();
    }
    let home = std::env::home_dir().unwrap_or_default();
    cache_in(&dir.join(".npmrc"), &home, &env).unwrap_or_else(|| usual.to_path_buf())
}

fn setting(name: &str, env: Env) -> Option<PathBuf> {
    [format!("npm_config_{name}"), format!("NPM_CONFIG_{}", name.to_uppercase())]
        .iter()
        .find_map(|n| env(n))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn cache_in(file: &Path, home: &Path, env: Env) -> Option<PathBuf> {
    let text = fs::read_to_string(file).ok()?;
    let mut found = None;
    // Settings after a [section] are not npm's.
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim).take_while(|l| !l.starts_with('[')) {
        if let Some((key, value)) = line.split_once('=')
            && key.trim() == "cache"
        {
            found = Some(expand(&unquote(value.trim()), env)).filter(|v| !v.is_empty());
        }
    }
    let value = found?;
    Some(match value.strip_prefix("~/").or(value.strip_prefix("~\\")) {
        Some(rest) => home.join(rest),
        None => file.parent()?.join(value),
    })
}

fn unquote(value: &str) -> String {
    if value.starts_with('"') {
        return serde_json::from_str(value).unwrap_or_else(|_| value.trim_matches('"').into());
    }
    if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        return inner.into();
    }
    let mut out = String::new();
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ';' | '#' => break,
            '\\' => out.push(chars.next_if(|n| ['\\', ';', '#'].contains(n)).unwrap_or('\\')),
            c => out.push(c),
        }
    }
    out.trim_end().into()
}

/// `${NAME}` from the environment. An unknown name stays as written, and `${NAME?}` becomes nothing.
fn expand(value: &str, env: Env) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some((before, after)) = rest.split_once("${") {
        let Some((name, tail)) = after.split_once('}') else { break };
        out.push_str(before);
        match (env(name.trim_end_matches('?')), name.ends_with('?')) {
            (Some(v), _) => out.push_str(&v.to_string_lossy()),
            (None, true) => {}
            (None, false) => out.push_str(&format!("${{{name}}}")),
        }
        rest = tail;
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npm_settings_files_are_read_the_way_npm_reads_them() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        let env = |n: &str| (n == "BIG").then(|| OsString::from("disk"));
        let from = |text: &str| {
            fs::write(home.join(".npmrc"), text).unwrap();
            cache(home, &env)
        };
        assert_eq!(from("registry=x\ncache = ~/my cache ; note\n"), home.join("my cache"));
        assert_eq!(from("cache=${BIG}/npm${NONE?}"), home.join("disk/npm"));
        assert_eq!(from("cache=\"a\\\\b\"").file_name(), home.join("a\\b").file_name());
        assert_eq!(unquote(r"D:\npm\\cache"), r"D:\npm\cache");
        let usual = from("; cache=no\n[other]\ncache=no");
        assert_eq!(usual, home.join(if cfg!(windows) { "npm-cache" } else { ".npm" }));
    }

    #[test]
    fn the_environment_wins_and_windows_uses_local_app_data() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(".npmrc"), "cache=other").unwrap();
        let set = |n: &str| (n == "npm_config_cache").then(|| OsString::from("/chosen"));
        assert_eq!(cache(d.path(), &set), PathBuf::from("/chosen"));
        fs::remove_file(d.path().join(".npmrc")).unwrap();
        let local = |n: &str| (n == "LOCALAPPDATA").then(|| OsString::from("L"));
        let expected = if cfg!(windows) { PathBuf::from("L").join("npm-cache") } else { d.path().join(".npm") };
        assert_eq!(cache(d.path(), &local), expected);
    }
}
