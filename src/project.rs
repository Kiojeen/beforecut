use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::Serialize;
use walkdir::WalkDir;

use crate::{cargo, gradle, js};

/// Where each package manager keeps its downloads.
#[derive(Clone, Debug)]
pub struct Caches {
    pub cargo_home: PathBuf,
    pub npm: PathBuf,
    pub bun: PathBuf,
    pub gradle: PathBuf,
    /// Extra Rust targets to check besides this machine.
    pub targets: Vec<String>,
}

impl Caches {
    pub fn from_env(targets: Vec<String>) -> Option<Self> {
        let home = std::env::home_dir()?;
        let var = |name: &str, default: &str| std::env::var_os(name).map(PathBuf::from).unwrap_or_else(|| home.join(default));
        Some(Self {
            cargo_home: var("CARGO_HOME", ".cargo"),
            npm: var("npm_config_cache", ".npm"),
            bun: var("BUN_INSTALL_CACHE_DIR", ".bun/install/cache"),
            gradle: var("GRADLE_USER_HOME", ".gradle"),
            targets,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Cargo,
    Npm,
    Bun,
    Pnpm,
    Yarn,
    Gradle,
}

impl Kind {
    fn of(file: &str) -> Option<Self> {
        Some(match file {
            "Cargo.lock" => Self::Cargo,
            "package-lock.json" => Self::Npm,
            "bun.lock" => Self::Bun,
            "pnpm-lock.yaml" => Self::Pnpm,
            "yarn.lock" => Self::Yarn,
            "gradle-wrapper.properties" => Self::Gradle,
            _ => return None,
        })
    }

    fn is_js(self) -> bool {
        matches!(self, Self::Npm | Self::Bun | Self::Pnpm | Self::Yarn)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "status", content = "detail", rename_all = "lowercase")]
pub enum Status {
    /// Every dependency is on this machine.
    Ready,
    /// Something would have to be downloaded.
    Missing(Vec<String>),
    /// Cannot be decided without running the build.
    Unsure(String),
}

#[derive(Debug, Serialize)]
pub struct Project {
    pub dir: PathBuf,
    pub kind: Kind,
    #[serde(flatten)]
    pub status: Status,
}

pub fn check(dir: &Path, kind: Kind, caches: &Caches) -> Status {
    let result = match kind {
        Kind::Cargo => cargo::check(dir, caches),
        Kind::Npm => js::npm(dir, caches),
        Kind::Bun => js::bun(dir, caches),
        Kind::Pnpm => js::pnpm(dir),
        Kind::Yarn => js::yarn(dir),
        Kind::Gradle => gradle::check(dir, caches),
    };
    result.unwrap_or_else(|e| Status::Unsure(format!("{e:#}")))
}

pub fn find(roots: &[PathBuf], caches: &Caches) -> Vec<Project> {
    const SKIP: &[&str] = &["node_modules", "target", "build", "dist", "vendor"];
    let mut found: Vec<(PathBuf, Kind)> = Vec::new();
    for root in roots {
        let walk = WalkDir::new(root).same_file_system(true).into_iter().filter_entry(|e| {
            let name = e.file_name().to_str().unwrap_or("");
            e.depth() == 0 || !e.file_type().is_dir() || !(name.starts_with('.') || SKIP.contains(&name))
        });
        for e in walk.flatten().filter(|e| e.file_type().is_file()) {
            if let Some(kind) = e.file_name().to_str().and_then(Kind::of) {
                // The Gradle file sits in <project>/gradle/wrapper/.
                let up = if kind == Kind::Gradle { 3 } else { 1 };
                if let Some(dir) = e.path().ancestors().nth(up) {
                    found.push((dir.to_path_buf(), kind));
                }
            }
        }
    }
    found.sort_by_key(|(d, k)| (d.clone(), *k as u8));
    found.dedup();
    let mut projects: Vec<Project> = found
        .into_par_iter()
        .map(|(dir, kind)| Project { status: check(&dir, kind, caches), dir, kind })
        .collect();
    // A leftover lockfile from another package manager is not a problem if one of them is ready.
    let ready: Vec<PathBuf> =
        projects.iter().filter(|p| p.kind.is_js() && p.status == Status::Ready).map(|p| p.dir.clone()).collect();
    projects.retain(|p| !p.kind.is_js() || p.status == Status::Ready || !ready.contains(&p.dir));
    projects
}
