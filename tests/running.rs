//! Which programs run, where, and whether they stop. Uses made-up tools on a made-up PATH.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use beforecut::run::{Cancel, live};

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A program that writes down where it ran and with what.
fn tool(folder: &Path, name: &str, log: &Path) {
    let log = log.display();
    if cfg!(windows) {
        write(&folder.join(format!("{name}.cmd")), &format!("@%SystemRoot%\\System32\\chcp.com 65001 >nul\r\n@echo {name} %*>>\"{log}\"\r\n@cd>>\"{log}\"\r\n"));
        // npm really does put a shell script of this name beside it.
        write(&folder.join(name), "not for Windows");
    } else {
        write(&folder.join(name), &format!("#!/bin/sh\necho {name} \"$@\" >>'{log}'\npwd >>'{log}'\n"));
        #[cfg(unix)]
        fs::set_permissions(folder.join(name), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
}

struct Place {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl Place {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = beforecut::run::plain(&temp.path().canonicalize().unwrap());
        Self { _temp: temp, root }
    }

    /// The real program, with a made-up home and nothing else on the PATH.
    fn beforecut(&self, path: &[&str], args: &[&str]) -> Output {
        let home = self.root.join("home");
        fs::create_dir_all(&home).unwrap();
        let mut path: Vec<PathBuf> = path.iter().map(PathBuf::from).collect();
        path.push(self.root.join("tools"));
        let mut c = Command::new(env!("CARGO_BIN_EXE_beforecut"));
        c.args(args).current_dir(&home).env("PATH", std::env::join_paths(path).unwrap());
        for name in ["HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA"] {
            c.env(name, &home);
        }
        for name in ["NoDefaultCurrentDirectoryInExePath", "CARGO_HOME", "GRADLE_USER_HOME", "npm_config_cache", "BUN_INSTALL", "BUN_INSTALL_CACHE_DIR", "XDG_CACHE_HOME"] {
            c.env_remove(name);
        }
        c.output().unwrap()
    }
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[test]
fn fetch_runs_the_tool_from_the_path_and_never_one_from_the_project() {
    let w = Place::new();
    let (log, evil) = (w.root.join("log"), w.root.join("evil"));
    let project = w.root.join("work").join("تقرير المبيعات & co (1)");
    write(&project.join("package-lock.json"), r#"{"packages":{
        "node_modules/a":{"version":"1.0.0","resolved":"https://r/@s%2fa/-/a.tgz?x=1&y=2"},
        "node_modules/b":{"version":"1.0.0"}}}"#);
    tool(&w.root.join("tools"), "npm", &log);
    tool(&project, "npm", &evil);
    tool(&project.join("node_modules/.bin"), "npm", &evil);
    let work = w.root.join("work").display().to_string();
    let inside = project.join("node_modules/.bin").display().to_string();
    let path = [".", "", inside.as_str()];

    let dry = w.beforecut(&path, &["fetch", "--dry-run", &work]);
    assert!(text(&dry).contains("npm cache add --ignore-scripts -- https://r/@s%2fa/-/a.tgz?x=1&y=2 b@1.0.0"), "{}", text(&dry));
    assert!(!log.exists());

    let real = w.beforecut(&path, &["fetch", &work]);
    assert!(text(&real).contains("still missing something"), "{}", text(&real));
    let ran = fs::read_to_string(&log).unwrap();
    assert!(ran.contains("https://r/@s%2fa/-/a.tgz?x=1&y=2") && ran.contains("--ignore-scripts"), "{ran}");
    assert!(ran.contains("تقرير المبيعات & co (1)"), "{ran}");
    assert!(!evil.exists(), "{}", fs::read_to_string(&evil).unwrap());
}

#[cfg(windows)]
#[test]
fn a_tool_does_not_pick_up_its_helper_from_the_project() {
    let w = Place::new();
    let (log, evil) = (w.root.join("log"), w.root.join("evil"));
    let project = w.root.join("work/app");
    write(&project.join("pnpm-lock.yaml"), "a");
    // pnpm.cmd looks for node by name when it is not beside it, and cmd.exe looks in the current folder first.
    write(&w.root.join("tools/pnpm.cmd"), "@node %*\r\n");
    tool(&w.root.join("tools"), "node", &log);
    tool(&project, "node", &evil);
    w.beforecut(&[], &["fetch", &w.root.join("work").display().to_string()]);
    assert!(log.exists() && !evil.exists());
}

#[test]
fn a_tool_that_is_only_in_the_project_counts_as_not_installed() {
    let w = Place::new();
    let evil = w.root.join("evil");
    let project = w.root.join("work/app");
    write(&project.join("pnpm-lock.yaml"), "a");
    tool(&project, "pnpm", &evil);
    let out = w.beforecut(&["."], &["fetch", &w.root.join("work").display().to_string()]);
    assert!(text(&out).contains("pnpm is not installed"), "{}", text(&out));
    assert!(!evil.exists());
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn yarn_scripts_stay_off_in_old_and_new_yarn() {
    let w = Place::new();
    write(&w.root.join("work/old/yarn.lock"), "# yarn lockfile v1\n");
    write(&w.root.join("work/new/yarn.lock"), "__metadata:\n  version: 8\n");
    let out = text(&w.beforecut(&[], &["fetch", "--dry-run", &w.root.join("work").display().to_string()]));
    assert!(out.contains("yarn install --immutable --mode=skip-build"), "{out}");
    assert!(out.contains("yarn install --frozen-lockfile --ignore-scripts"), "{out}");
}

#[test]
fn gradle_runs_the_projects_own_wrapper() {
    let w = Place::new();
    let log = w.root.join("log");
    let project = w.root.join("work/تطبيق جديد");
    write(&project.join("gradle/wrapper/gradle-wrapper.properties"), "distributionUrl=https\\://x/gradle-9.0-bin.zip\n");
    let work = w.root.join("work").display().to_string();
    assert!(text(&w.beforecut(&[], &["fetch", &work])).contains("this project has no gradlew"));
    tool(&project, "gradlew", &log);
    if cfg!(windows) {
        fs::rename(project.join("gradlew.cmd"), project.join("gradlew.bat")).unwrap();
    }
    w.beforecut(&[], &["fetch", &work]);
    let ran = fs::read_to_string(&log).unwrap();
    assert!(ran.contains("gradlew --version") && ran.contains("تطبيق جديد"), "{ran}");
}

#[cfg(windows)]
#[test]
fn folders_with_very_long_paths_work_or_say_why() {
    let w = Place::new();
    let log = w.root.join("log");
    let mut project = w.root.join("work");
    while project.as_os_str().len() < 330 {
        project.push("a folder with quite a long name");
    }
    write(&project.join("pnpm-lock.yaml"), "a");
    tool(&w.root.join("tools"), "pnpm", &log);
    let out = text(&w.beforecut(&[], &["fetch", &w.root.join("work").display().to_string()]));
    // Short names can be switched off for a disk. Then it has to be said.
    assert!(log.exists() || out.contains("too long"), "{out}");
}

#[cfg(not(target_os = "linux"))]
#[test]
fn prove_says_it_needs_linux_and_runs_nothing() {
    let w = Place::new();
    let log = w.root.join("log");
    tool(&w.root.join("tools"), "npm", &log);
    let out = w.beforecut(&[], &["prove", "--", "npm", "test"]);
    assert!(!out.status.success());
    assert!(text(&out).contains("only works on Linux"), "{}", text(&out));
    assert!(!log.exists());
}

#[test]
fn cancel_stops_what_the_program_started_too() {
    let w = Place::new();
    let beat = w.root.join("beat");
    // A script that starts another program and waits for it, as npm.cmd does with node.
    let mut c = if cfg!(windows) {
        let inner = w.root.join("inner.cmd");
        write(&inner, &format!("@echo started\r\n:again\r\n@echo x>>\"{}\"\r\n@%SystemRoot%\\System32\\ping.exe -n 2 127.0.0.1 >nul\r\n@goto again\r\n", beat.display()));
        let outer = w.root.join("outer.cmd");
        write(&outer, &format!("@cmd /c \"{}\"\r\n", inner.display()));
        Command::new(outer)
    } else {
        let mut c = Command::new("sh");
        c.args(["-c", "sh -c 'echo started; while :; do echo x >>\"$0\"; sleep 1; done' \"$0\"; true"]).arg(&beat);
        c
    };
    let cancel = Cancel::default();
    let start = Instant::now();
    let status = live(&mut c, Some(&cancel), &|_, line| {
        assert_eq!(line, "started");
        cancel.cancel();
    });
    assert!(status.unwrap().is_none());
    assert!(start.elapsed() < Duration::from_secs(10));
    std::thread::sleep(Duration::from_millis(500));
    let size = || fs::metadata(&beat).map_or(0, |m| m.len());
    let before = size();
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(size(), before, "it still runs");
}

#[test]
fn output_arrives_line_by_line_without_colours() {
    let w = Place::new();
    let file = w.root.join("out.txt");
    write(&file, "\u{1b}[32mgreen\u{1b}[0m\r\nالعربية\r50%\r100%\nlast");
    let mut c = Command::new(if cfg!(windows) { "cmd" } else { "cat" });
    if cfg!(windows) {
        c.args(["/c", "type"]);
    }
    let seen = std::sync::Mutex::new(Vec::new());
    let status = live(c.arg(&file), None, &|_, l| seen.lock().unwrap().push(l.to_string())).unwrap().unwrap();
    assert!(status.success());
    assert_eq!(*seen.lock().unwrap(), ["green", "العربية", "50%", "100%", "last"]);
}
