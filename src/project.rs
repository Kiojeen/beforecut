use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use rayon::prelude::*;
use serde::Serialize;
use walkdir::{DirEntry, WalkDir};

use crate::run::{self, Cancel};
use crate::{cargo, gradle, js, npmrc};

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
        Some(Self::new(&std::env::home_dir()?, &|name| std::env::var_os(name), targets))
    }

    pub fn new(home: &Path, env: npmrc::Env, targets: Vec<String>) -> Self {
        let var = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        // The order bun itself looks in.
        let bun = var("BUN_INSTALL_CACHE_DIR")
            .or_else(|| Some(var("BUN_INSTALL")?.join("install/cache")))
            .or_else(|| Some(var("XDG_CACHE_HOME")?.join(".bun/install/cache")));
        Self {
            cargo_home: var("CARGO_HOME").unwrap_or_else(|| home.join(".cargo")),
            npm: npmrc::cache(home, env),
            bun: bun.unwrap_or_else(|| home.join(".bun/install/cache")),
            gradle: var("GRADLE_USER_HOME").unwrap_or_else(|| home.join(".gradle")),
            targets,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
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

    pub fn name(self) -> &'static str {
        match self {
            Self::Cargo => "cargo",
            Self::Npm => "npm",
            Self::Bun => "bun",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Gradle => "gradle",
        }
    }

    pub fn is_js(self) -> bool {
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

#[derive(Clone, Debug, Serialize)]
pub struct Project {
    pub dir: PathBuf,
    pub kind: Kind,
    #[serde(flatten)]
    pub status: Status,
}

impl Project {
    /// Why it is not simply ready, naming at most this many missing things.
    pub fn reason(&self, most: usize) -> String {
        match &self.status {
            Status::Ready => String::new(),
            Status::Unsure(why) => why.clone(),
            Status::Missing(list) => {
                let more = if list.len() > most { format!(" and {} more", list.len() - most) } else { String::new() };
                // Cargo reports only the first crate it cannot find.
                let more = if self.kind == Kind::Cargo { ", maybe more".to_string() } else { more };
                format!("{}{more}", list[..list.len().min(most)].join(", "))
            }
        }
    }
}

pub fn check(dir: &Path, kind: Kind, caches: &Caches) -> Status {
    check_until(dir, kind, caches, None)
}

pub fn check_until(dir: &Path, kind: Kind, caches: &Caches, cancel: Option<&Cancel>) -> Status {
    let result = match kind {
        Kind::Cargo => cargo::check(dir, caches, cancel),
        Kind::Npm => js::npm(dir, caches),
        Kind::Bun => js::bun(dir, caches),
        Kind::Pnpm => js::pnpm(dir),
        Kind::Yarn => js::yarn(dir),
        Kind::Gradle => gradle::check(dir, caches),
    };
    result.unwrap_or_else(|e| Status::Unsure(format!("{e:#}")))
}

/// How far a search has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Looking { folders: usize },
    Checking { done: usize, of: usize },
}

#[derive(Default)]
pub struct Found {
    pub projects: Vec<Project>,
    /// Folders that could not be opened, so a project inside would go unnoticed.
    pub unreadable: usize,
    /// Projects that were found and not checked, because the search was cancelled.
    pub unchecked: usize,
    pub cancelled: bool,
}

pub fn find(roots: &[PathBuf], caches: &Caches) -> Vec<Project> {
    find_until(roots, caches, None, &|_| {}).projects
}

pub fn find_until(roots: &[PathBuf], caches: &Caches, cancel: Option<&Cancel>, progress: &(dyn Fn(Progress) + Sync)) -> Found {
    let cancelled = || cancel.is_some_and(Cancel::is_cancelled);
    let mut found: Vec<(PathBuf, Kind)> = Vec::new();
    let (mut folders, mut unreadable) = (0, 0);
    for root in roots {
        let walk = WalkDir::new(root).same_file_system(true).into_iter().filter_entry(|e| e.depth() == 0 || !e.file_type().is_dir() || !skip(e));
        for e in walk.take_while(|_| !cancelled()) {
            let Ok(e) = e else {
                unreadable += 1;
                continue;
            };
            if e.file_type().is_dir() {
                folders += 1;
                progress(Progress::Looking { folders });
            }
            if e.file_type().is_file()
                && let Some(kind) = e.file_name().to_str().and_then(Kind::of)
            {
                // The Gradle file sits in <project>/gradle/wrapper/.
                let up = if kind == Kind::Gradle { 3 } else { 1 };
                if let Some(dir) = e.path().ancestors().nth(up) {
                    found.push((run::plain(dir), kind));
                }
            }
        }
    }
    found.sort_by_key(|(d, k)| (d.clone(), *k as u8));
    found.dedup();
    let of = found.len();
    let done = AtomicUsize::new(0);
    progress(Progress::Checking { done: 0, of });
    let mut projects: Vec<Project> = found
        .into_par_iter()
        .filter_map(|(dir, kind)| {
            if cancelled() {
                return None;
            }
            let status = check_until(&dir, kind, caches, cancel);
            // A check that was cut short has no answer.
            if cancelled() {
                return None;
            }
            progress(Progress::Checking { done: done.fetch_add(1, Ordering::Relaxed) + 1, of });
            Some(Project { status, dir, kind })
        })
        .collect();
    let unchecked = of - projects.len();
    drop_leftovers(&mut projects);
    Found { projects, unreadable, unchecked, cancelled: cancelled() }
}

/// Folders with installed packages, build results or programs, not the owner's projects.
fn skip(e: &DirEntry) -> bool {
    const SKIP: &[&str] = &["node_modules", "target", "build", "dist", "vendor"];
    let name = e.file_name().to_str().unwrap_or("");
    name.starts_with('.') || SKIP.contains(&name) || hidden(e)
}

/// What Windows and macOS hide without a dot, like AppData and Library. Both are full of other programs' lockfiles.
#[cfg(windows)]
fn hidden(e: &DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 2;
    e.metadata().is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
}

#[cfg(not(windows))]
fn hidden(e: &DirEntry) -> bool {
    cfg!(target_os = "macos") && std::env::home_dir().is_some_and(|h| e.path() == h.join("Library"))
}

/// A leftover lockfile from another package manager is not a problem if one of them is ready.
pub fn drop_leftovers(projects: &mut Vec<Project>) {
    let ready: Vec<PathBuf> =
        projects.iter().filter(|p| p.kind.is_js() && p.status == Status::Ready).map(|p| p.dir.clone()).collect();
    projects.retain(|p| !p.kind.is_js() || p.status == Status::Ready || !ready.contains(&p.dir));
}
