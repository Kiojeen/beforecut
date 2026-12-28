use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};

use crate::project::{Caches, Status};

/// Cargo itself knows best which crates this machine needs, so ask it with the network off.
pub fn check(dir: &Path, caches: &Caches) -> Result<Status> {
    let out = command(dir, caches)?.arg("--offline").output().context("cannot run cargo")?;
    if out.status.success() {
        return Ok(Status::Ready);
    }
    Ok(explain(&String::from_utf8_lossy(&out.stderr)))
}

pub fn command(dir: &Path, caches: &Caches) -> Result<Command> {
    let mut c = Command::new("cargo");
    c.args(["fetch", "--locked", "--target", host()?]).current_dir(dir);
    for t in &caches.targets {
        c.args(["--target", t]);
    }
    // Without this, rustup would try to download a missing toolchain.
    c.env("RUSTUP_AUTO_INSTALL", "0").env("CARGO_HOME", &caches.cargo_home).env("CARGO_TERM_COLOR", "never");
    Ok(c)
}

fn host() -> Result<&'static str> {
    use std::sync::OnceLock;
    static HOST: OnceLock<Option<String>> = OnceLock::new();
    HOST.get_or_init(|| {
        let out = Command::new("rustc").arg("-vV").output().ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        text.lines().find_map(|l| l.strip_prefix("host: ")).map(String::from)
    })
    .as_deref()
    .context("cannot ask rustc for this machine's target")
}

fn explain(stderr: &str) -> Status {
    let causes: Vec<&str> = stderr.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let toolchain = causes.iter().find(|l| l.contains("toolchain") && l.contains("not installed"));
    if let Some(l) = toolchain {
        return Status::Missing(vec![l.trim_start_matches("error: ").to_string()]);
    }
    if stderr.contains("--locked") && (stderr.contains("cannot update the lock file") || stderr.contains("needs to be updated")) {
        return Status::Unsure("Cargo.lock does not match Cargo.toml: run `cargo build` once while online".into());
    }
    let offline = stderr.contains("--offline") || stderr.contains("offline mode") || stderr.contains("offline was specified");
    let mut named: Vec<String> = causes
        .iter()
        .filter_map(|l| {
            let l = l.trim_start_matches("error: ");
            l.strip_prefix("failed to download `")
                .or(l.strip_prefix("no matching package named `"))
                .or(l.strip_prefix("failed to load source for dependency `"))
                .and_then(|r| r.split('`').next())
                .map(String::from)
        })
        .collect();
    named.dedup();
    if offline || !named.is_empty() {
        if named.is_empty() {
            named.push("crates that were never downloaded".into());
        }
        return Status::Missing(named);
    }
    Status::Unsure(causes.first().map_or("cargo failed".into(), |l| l.trim_start_matches("error: ").to_string()))
}
