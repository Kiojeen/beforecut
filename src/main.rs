use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use beforecut::project::{Caches, Project, Status, check, find};
use beforecut::{fetch, run};
use clap::{Parser, Subcommand};

/// Check which of your projects will still build when the internet goes off.
#[derive(Parser)]
#[command(version, args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Folders to search [default: the current folder]
    paths: Vec<PathBuf>,
    /// Extra Rust target to check, like aarch64-linux-android
    #[arg(long)]
    target: Vec<String>,
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Download everything that is missing, while you still can
    Fetch {
        paths: Vec<PathBuf>,
        #[arg(long)]
        target: Vec<String>,
        /// Show what would run, and stop
        #[arg(long)]
        dry_run: bool,
    },
    /// Run a command with no network at all, to prove it works. Linux only
    Prove {
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        None => {
            let projects = search(cli.paths, cli.target)?.0;
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&projects)?);
            } else {
                print(&projects);
            }
            if projects.iter().any(|p| matches!(p.status, Status::Missing(_))) {
                std::process::exit(1);
            }
            Ok(())
        }
        Some(Cmd::Fetch { paths, target, dry_run }) => fetch(paths, target, dry_run),
        Some(Cmd::Prove { command }) => prove(&command),
    }
}

fn search(mut paths: Vec<PathBuf>, targets: Vec<String>) -> Result<(Vec<Project>, Caches)> {
    if paths.is_empty() {
        paths.push(".".into());
    }
    let real = |p: &PathBuf| run::full(p).with_context(|| format!("cannot open {}", p.display()));
    let paths: Vec<PathBuf> = paths.iter().map(real).collect::<Result<_>>()?;
    let caches = Caches::from_env(targets).context("cannot find your home folder")?;
    Ok((find(&paths, &caches), caches))
}

fn print(projects: &[Project]) {
    let mut counts = [0; 3];
    for p in projects {
        let (n, label) = match &p.status {
            Status::Ready => (0, "ready  "),
            Status::Missing(_) => (1, "MISSING"),
            Status::Unsure(_) => (2, "unsure "),
        };
        let detail = p.reason(3);
        counts[n] += 1;
        println!("{label}  {:<6}  {}", p.kind.name(), p.dir.display());
        if !detail.is_empty() {
            println!("                 {detail}");
        }
    }
    println!("{} ready, {} missing something, {} unsure", counts[0], counts[1], counts[2]);
    if counts[1] > 0 {
        println!("Run `beforecut fetch` with the same folders while you are online.");
    }
}

fn fetch(paths: Vec<PathBuf>, targets: Vec<String>, dry_run: bool) -> Result<()> {
    let (projects, caches) = search(paths, targets)?;
    let mut failed = 0;
    for p in projects.iter().filter(|p| matches!(p.status, Status::Missing(_))) {
        println!("{}", p.dir.display());
        let steps = fetch::steps(p, &caches).unwrap_or_else(|e| {
            println!("  {e:#}");
            vec![]
        });
        for step in steps {
            println!("  {}", step.short());
            match step.command {
                Err(why) => println!("  cannot run: {why:#}"),
                Ok(mut c) => {
                    if !dry_run && !c.status().is_ok_and(|s| s.success()) {
                        println!("  failed");
                    }
                }
            }
        }
        if !dry_run && matches!(check(&p.dir, p.kind, &caches), Status::Missing(_)) {
            println!("  still missing something");
            failed += 1;
        }
    }
    if failed > 0 {
        bail!("{failed} project(s) are still not ready");
    }
    if !dry_run {
        println!("Everything that can be checked is ready.");
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn prove(_: &[String]) -> Result<()> {
    let os = if cfg!(windows) { "Windows" } else { "this system" };
    bail!("`prove` only works on Linux, which can run a program with no network at all. {os} has no such thing, so nothing was run and nothing is proved")
}

#[cfg(target_os = "linux")]
fn prove(command: &[String]) -> Result<()> {
    if !std::path::Path::new("/proc/self/ns/net").exists() {
        bail!("`prove` needs Linux");
    }
    // A private network with only loopback, which Gradle and dev servers need.
    let status = std::process::Command::new("unshare")
        .args(["--map-root-user", "--net", "--", "sh", "-c", "ip link set lo up 2>/dev/null; exec \"$@\"", "sh"])
        .args(command)
        .status()
        .context("cannot run unshare (part of util-linux)")?;
    if status.success() {
        println!("Works without internet.");
        return Ok(());
    }
    eprintln!("Failed without internet.");
    std::process::exit(status.code().unwrap_or(1));
}
