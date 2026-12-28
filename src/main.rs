use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use beforecut::project::{Caches, Kind, Project, Status, check, find};
use beforecut::{cargo, js};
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
    /// Run a command with no network at all, to prove it works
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
    let paths: Vec<PathBuf> =
        paths.iter().map(|p| p.canonicalize().with_context(|| format!("cannot open {}", p.display()))).collect::<Result<_>>()?;
    let caches = Caches::from_env(targets).context("cannot find your home folder")?;
    Ok((find(&paths, &caches), caches))
}

fn print(projects: &[Project]) {
    let mut counts = [0; 3];
    for p in projects {
        let kind = format!("{:?}", p.kind).to_lowercase();
        let (n, label, detail) = match &p.status {
            Status::Ready => (0, "ready  ", String::new()),
            Status::Missing(list) => {
                let more = if list.len() > 3 { format!(" and {} more", list.len() - 3) } else { String::new() };
                // Cargo reports only the first crate it cannot find.
                let more = if p.kind == Kind::Cargo { ", maybe more".to_string() } else { more };
                (1, "MISSING", format!("{}{more}", list[..list.len().min(3)].join(", ")))
            }
            Status::Unsure(why) => (2, "unsure ", why.clone()),
        };
        counts[n] += 1;
        println!("{label}  {kind:<6}  {}", p.dir.display());
        if !detail.is_empty() {
            println!("                 {detail}");
        }
    }
    println!("{} ready, {} missing something, {} unsure", counts[0], counts[1], counts[2]);
    if counts[1] > 0 {
        println!("Run `beforecut fetch` with the same folders while you are online.");
    }
}

fn commands(p: &Project, caches: &Caches) -> Result<Vec<Command>> {
    let run = |program: &str, args: &[&str]| {
        let mut c = Command::new(program);
        c.args(args).current_dir(&p.dir);
        c
    };
    Ok(match p.kind {
        Kind::Cargo => {
            let mut c = cargo::command(&p.dir, caches)?;
            c.env_remove("RUSTUP_AUTO_INSTALL");
            vec![c]
        }
        // Fills the cache and leaves node_modules alone.
        Kind::Npm => {
            let missing = js::npm_missing(&p.dir, caches)?;
            let specs: Vec<String> = missing.into_iter().map(|(id, url)| url.unwrap_or(id)).collect();
            specs.chunks(50).map(|c| {
                let mut cmd = run("npm", &["cache", "add"]);
                cmd.args(c);
                cmd
            }).collect()
        }
        Kind::Bun => vec![run("bun", &["install", "--frozen-lockfile", "--ignore-scripts"])],
        Kind::Pnpm => vec![run("pnpm", &["install", "--frozen-lockfile", "--ignore-scripts"])],
        Kind::Yarn => vec![run("yarn", &["install"])],
        Kind::Gradle => vec![run("./gradlew", &["--version"])],
    })
}

fn fetch(paths: Vec<PathBuf>, targets: Vec<String>, dry_run: bool) -> Result<()> {
    let (projects, caches) = search(paths, targets)?;
    let mut failed = 0;
    for p in projects.iter().filter(|p| matches!(p.status, Status::Missing(_))) {
        println!("{}", p.dir.display());
        for mut c in commands(p, &caches)? {
            let args: Vec<_> = c.get_args().map(|a| a.to_string_lossy()).collect();
            let shown = if args.len() > 8 { format!("{} ... ({} items)", args[..3].join(" "), args.len() - 2) } else { args.join(" ") };
            println!("  {} {shown}", c.get_program().to_string_lossy());
            if !dry_run && !c.status().is_ok_and(|s| s.success()) {
                println!("  failed");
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

fn prove(command: &[String]) -> Result<()> {
    if !Path::new("/proc/self/ns/net").exists() {
        bail!("`prove` needs Linux");
    }
    // A private network with only loopback, which Gradle and dev servers need.
    let status = Command::new("unshare")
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
