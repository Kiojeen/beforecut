use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

use anyhow::{Context, Result, anyhow};

use crate::project::{Caches, Status};
use crate::run::{self, Cancel, Stream};

/// An address that leads nowhere. Versions of rustup from before RUSTUP_AUTO_INSTALL would download without asking.
const NOWHERE: &str = "file:///beforecut-never-downloads";

/// Cargo itself knows best which crates this machine needs, so ask it with the network off.
pub fn check(dir: &Path, caches: &Caches, cancel: Option<&Cancel>) -> Result<Status> {
    if let Some(what) = own_program(dir, caches) {
        return Ok(Status::Unsure(format!("{what}, and checking never runs a project's own programs")));
    }
    let host = match host(dir, cancel)? {
        Ok(h) => h,
        Err(why) => return Ok(explain(&why)),
    };
    let mut c = command(dir, caches, Some(&host))?;
    no_downloads(c.arg("--offline"));
    let (ok, _, err) = output(&mut c, cancel)?;
    Ok(if ok { Status::Ready } else { explain(&err) })
}

/// What `fetch` runs. Without its toolchain the target is not known yet, so then cargo gets the crates for every target.
pub fn fetch(dir: &Path, caches: &Caches) -> Result<Command> {
    let host = host(dir, None)?.ok();
    command(dir, caches, host.as_deref())
}

fn command(dir: &Path, caches: &Caches, host: Option<&str>) -> Result<Command> {
    let mut c = run::command("cargo", dir)?;
    c.args(["fetch", "--locked"]);
    if let Some(host) = host {
        for t in std::iter::once(host).chain(caches.targets.iter().map(String::as_str)) {
            c.args(["--target", t]);
        }
    }
    // A project's cargo settings can name another rustc or a wrapper, and cargo would run it even to list crates.
    c.env("RUSTC_WRAPPER", "").env("RUSTC_WORKSPACE_WRAPPER", "");
    if std::env::var_os("RUSTC").is_none()
        && let Ok(rustc) = run::command("rustc", dir)
    {
        c.env("RUSTC", rustc.get_program());
    }
    c.env("CARGO_HOME", &caches.cargo_home).env("CARGO_TERM_COLOR", "never");
    Ok(c)
}

fn no_downloads(c: &mut Command) {
    c.env("RUSTUP_AUTO_INSTALL", "0").env("RUSTUP_DIST_SERVER", NOWHERE);
}

fn output(c: &mut Command, cancel: Option<&Cancel>) -> Result<(bool, String, String)> {
    let (out, err) = (Mutex::new(String::new()), Mutex::new(String::new()));
    let status = run::live(c, cancel, &|from, line| {
        let mut text = if from == Stream::Out { &out } else { &err }.lock().unwrap();
        text.push_str(line);
        text.push('\n');
    })
    .with_context(|| format!("cannot run {}", c.get_program().to_string_lossy()))?
    .context("cancelled")?;
    Ok((status.success(), out.into_inner().unwrap(), err.into_inner().unwrap()))
}

/// The target of the toolchain this project uses, or what rustc said instead.
fn host(dir: &Path, cancel: Option<&Cancel>) -> Result<Result<String, String>> {
    let mut c = run::command("rustc", dir)?;
    no_downloads(c.arg("-vV"));
    let (ok, out, err) = output(&mut c, cancel)?;
    if !ok {
        return Ok(Err(err));
    }
    let host = out.lines().find_map(|l| l.strip_prefix("host: ")).ok_or_else(|| anyhow!("cannot ask rustc for this machine's target"))?;
    Ok(Ok(host.to_string()))
}

/// Settings that would make cargo or rustup run something the project brought along.
fn own_program(dir: &Path, caches: &Caches) -> Option<&'static str> {
    let toolchain = dir.ancestors().flat_map(|d| [d.join("rust-toolchain"), d.join("rust-toolchain.toml")]).find_map(|f| fs::read_to_string(f).ok());
    if toolchain.is_some_and(|t| t.lines().any(|l| l.split('#').next().is_some_and(|l| l.contains("path")))) {
        return Some("rust-toolchain.toml points to a toolchain in a folder");
    }
    let configs = dir.ancestors().map(|d| d.join(".cargo")).filter(|d| *d != caches.cargo_home);
    let mut texts = configs.flat_map(|d| [d.join("config.toml"), d.join("config")]).filter_map(|f| fs::read_to_string(f).ok());
    texts
        .any(|t| ["codegen-backend", "LD_PRELOAD", "DYLD_INSERT_LIBRARIES"].iter().any(|w| t.contains(w)))
        .then_some("the project's cargo settings load extra code into rustc")
}

fn explain(stderr: &str) -> Status {
    let causes: Vec<&str> = stderr.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let toolchain = causes.iter().find(|l| l.contains("toolchain") && l.contains("not installed"));
    if let Some(l) = toolchain {
        return Status::Missing(vec![l.trim_start_matches("error: ").to_string()]);
    }
    if stderr.contains(NOWHERE) {
        return Status::Missing(vec!["its Rust toolchain".into()]);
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
