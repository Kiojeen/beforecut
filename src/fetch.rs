//! What has to run to download the missing parts of a project.

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::project::{Caches, Kind, Project};
use crate::{cargo, js, run};

/// One command, and how to show it before it runs.
pub struct Step {
    pub program: &'static str,
    pub args: Vec<String>,
    /// Or the reason it cannot run here.
    pub command: Result<Command>,
}

impl Step {
    fn new(program: &'static str, args: &[&str], dir: &Path) -> Self {
        let command = run::command(program, dir).map(|mut c| {
            c.args(args);
            c
        });
        Self { program, args: args.iter().map(|a| a.to_string()).collect(), command }
    }

    /// On one line. A long list of packages is only counted.
    pub fn short(&self) -> String {
        // The packages come after a lone `--`.
        match self.args.iter().position(|a| a == "--") {
            Some(n) if self.args.len() - n > 6 => {
                format!("{} {} ... ({} items)", self.program, self.args[..n].join(" "), self.args.len() - n - 1)
            }
            _ => format!("{} {}", self.program, self.args.join(" ")),
        }
    }
}

/// The commands for one project. Install scripts stay off in all of them.
pub fn steps(p: &Project, caches: &Caches) -> Result<Vec<Step>> {
    let dir = &p.dir;
    let one = |program, args: &[&str]| Ok(vec![Step::new(program, args, dir)]);
    match p.kind {
        Kind::Cargo => {
            let command = cargo::fetch(dir, caches);
            let args = match &command {
                Ok(c) => c.get_args().map(|a| a.to_string_lossy().into_owned()).collect(),
                Err(_) => vec!["fetch".into(), "--locked".into()],
            };
            Ok(vec![Step { program: "cargo", args, command }])
        }
        // Fills the cache and leaves node_modules alone.
        Kind::Npm => {
            let specs: Vec<String> = js::npm_missing(dir, caches)?.into_iter().map(|(id, url)| url.unwrap_or(id)).collect();
            Ok(batches(&specs)
                .into_iter()
                .map(|specs| {
                    // Without `--`, an address from the lockfile that starts with a dash would be an option.
                    let mut args = vec!["cache", "add", "--ignore-scripts", "--"];
                    args.extend(specs.iter().map(String::as_str));
                    let mut step = Step::new("npm", &args, dir);
                    // npm prepares packages from git with a second npm, which only sees the environment.
                    if let Ok(c) = &mut step.command {
                        c.env("npm_config_ignore_scripts", "true");
                    }
                    step
                })
                .collect())
        }
        Kind::Bun => one("bun", &["install", "--frozen-lockfile", "--ignore-scripts"]),
        Kind::Pnpm => one("pnpm", &["install", "--frozen-lockfile", "--ignore-scripts"]),
        // Yarn 2 and later call the same thing by another name.
        Kind::Yarn if std::fs::read_to_string(dir.join("yarn.lock"))?.contains("__metadata:") => {
            one("yarn", &["install", "--immutable", "--mode=skip-build"])
        }
        Kind::Yarn => one("yarn", &["install", "--frozen-lockfile", "--ignore-scripts"]),
        Kind::Gradle => {
            let program = if cfg!(windows) { r".\gradlew.bat" } else { "./gradlew" };
            let command = run::gradlew(dir).map(|mut c| {
                c.arg("--version");
                c
            });
            Ok(vec![Step { program, args: vec!["--version".into()], command }])
        }
    }
}

/// At most 50 at a time, and short enough for cmd.exe, which stops at 8191 characters.
fn batches(specs: &[String]) -> Vec<&[String]> {
    const LONGEST: usize = 6000;
    let mut out = Vec::new();
    let (mut start, mut length) = (0, 0);
    for (n, spec) in specs.iter().enumerate() {
        // Each % becomes several characters on the way through cmd.exe.
        let size = spec.len() + 3 + 9 * spec.matches('%').count();
        if n > start && (n - start == 50 || length + size > LONGEST) {
            out.push(&specs[start..n]);
            (start, length) = (n, 0);
        }
        length += size;
    }
    if start < specs.len() {
        out.push(&specs[start..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_are_small_enough_and_lose_nothing() {
        let short: Vec<String> = (0..120).map(|n| format!("p{n}@1.0.0")).collect();
        assert_eq!(batches(&short).iter().map(|b| b.len()).collect::<Vec<_>>(), [50, 50, 20]);
        let long: Vec<String> = (0..120).map(|n| format!("https://registry/{n}/{}", "x".repeat(200))).collect();
        assert!(batches(&long).iter().all(|b| b.iter().map(|s| s.len() + 3).sum::<usize>() <= 6000));
        assert_eq!(batches(&long).concat(), long);
        assert!(batches(&[]).is_empty());
    }

    #[test]
    fn long_commands_are_shortened() {
        let step = |n: usize| {
            let mut args: Vec<String> = ["cache", "add", "--ignore-scripts", "--"].map(String::from).into();
            args.extend((0..n).map(|n| format!("p{n}@1")));
            Step { program: "npm", args, command: Err(anyhow::anyhow!("")) }.short()
        };
        assert_eq!(step(2), "npm cache add --ignore-scripts -- p0@1 p1@1");
        assert_eq!(step(30), "npm cache add --ignore-scripts ... (30 items)");
    }
}
