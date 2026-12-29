use std::fs;
use std::path::Path;

use beforecut::project::{Caches, Kind, Progress, Status, check, find, find_until};
use beforecut::run::Cancel;

fn caches(root: &Path) -> Caches {
    let sub = |n: &str| root.join("caches").join(n);
    Caches { cargo_home: sub("cargo"), npm: sub("npm"), bun: sub("bun"), gradle: sub("gradle"), targets: vec![] }
}

/// This machine and another one, as npm names them.
const OURS: &str = if cfg!(windows) { "win32" } else if cfg!(target_os = "macos") { "darwin" } else { "linux" };
const OTHER: &str = if cfg!(windows) { "linux" } else { "win32" };

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn npm_uses_cache_or_node_modules_and_skips_other_platforms() {
    let d = tempfile::tempdir().unwrap();
    let (p, c) = (d.path().join("app"), caches(d.path()));
    // sha512-AAEC is not a real digest, but the cache layout only depends on the bytes.
    write(&p.join("package-lock.json"), &r#"{"lockfileVersion":3,"packages":{"":{},
        "node_modules/a":{"version":"1.0.0","integrity":"sha512-AAECAw==","resolved":"https://x/a.tgz"},
        "node_modules/@s/b":{"version":"2.0.0","integrity":"sha512-BAUGBw=="},
        "node_modules/win":{"version":"1.0.0","os":["OTHER"],"optional":true}}}"#.replace("OTHER", OTHER));
    let Status::Missing(m) = check(&p, Kind::Npm, &c) else { panic!() };
    assert_eq!(m.len(), 2);
    write(&c.npm.join("_cacache/content-v2/sha512/00/01/0203"), "x");
    assert_eq!(check(&p, Kind::Npm, &c), Status::Missing(vec!["@s/b@2.0.0".into()]));
    write(&p.join("node_modules/@s/b/package.json"), r#"{"version":"1.9.9"}"#);
    assert!(matches!(check(&p, Kind::Npm, &c), Status::Missing(_)));
    write(&p.join("node_modules/@s/b/package.json"), r#"{"version":"2.0.0"}"#);
    assert_eq!(check(&p, Kind::Npm, &c), Status::Ready);
}

#[test]
fn bun_cache() {
    let d = tempfile::tempdir().unwrap();
    let (p, c) = (d.path().join("app"), caches(d.path()));
    write(&p.join("bun.lock"), &r#"{"lockfileVersion": 1, "workspaces": { "": { "name": "app", "dependencies": { "a": "1", "mine": "*" } } }, "packages": {
        "a": ["a@1.0.0", "", { "dependencies": { "@s/b": "2" }, "optionalDependencies": { "wasm": "1", "inside": "1" } }, "sha512-x"],
        "wasm": ["wasm@1.0.0", "", { "cpu": "none", "dependencies": { "only-wasm": "1" } }, "sha512-x"],
        "inside": ["inside@1.0.0", "", { "bundled": true, "dependencies": { "deep": "1" } }, "sha512-x"],
        "deep": ["deep@1.0.0", "", {}, "sha512-x"],
        "only-wasm": ["only-wasm@1.0.0", "", {}, "sha512-x"],
        "@s/b": ["@s/b@2.0.0", "", { "os": "OURS" }, "sha512-x"],
        "mine": ["mine@workspace:packages/mine"],
    }}"#.replace("OURS", OURS));
    assert_eq!(check(&p, Kind::Bun, &c), Status::Missing(vec!["@s/b@2.0.0".into(), "a@1.0.0".into()]));
    fs::create_dir_all(c.bun.join("a@1.0.0@@@1")).unwrap();
    fs::create_dir_all(c.bun.join("@s/b@2.0.0@@@1")).unwrap();
    assert_eq!(check(&p, Kind::Bun, &c), Status::Ready);
}

#[test]
fn cargo_with_an_empty_cache() {
    let d = tempfile::tempdir().unwrap();
    let (p, c) = (d.path().join("app"), caches(d.path()));
    write(&p.join("src/main.rs"), "fn main() {}");
    write(&p.join("Cargo.toml"), "[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n");
    write(&p.join("Cargo.lock"), "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n");
    assert_eq!(check(&p, Kind::Cargo, &c), Status::Ready);
    write(&p.join("Cargo.toml"), "[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n[dependencies]\nitoa='=1.0.11'\n");
    write(&p.join("Cargo.lock"), "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\ndependencies = [\n \"itoa\",\n]\n\n[[package]]\nname = \"itoa\"\nversion = \"1.0.11\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"49f1f14873335454500d59611f1cf4a4b0f786f9ac11f4312a78e4cf2566695b\"\n");
    let s = check(&p, Kind::Cargo, &c);
    assert!(matches!(&s, Status::Missing(m) if m[0].contains("itoa")), "{s:?}");
}

#[test]
fn gradle_and_leftover_lockfiles() {
    let d = tempfile::tempdir().unwrap();
    let (p, c) = (d.path().join("app"), caches(d.path()));
    write(&p.join("gradle/wrapper/gradle-wrapper.properties"), "distributionUrl=https\\://services.gradle.org/distributions/gradle-9.0-bin.zip\n");
    assert_eq!(check(&p, Kind::Gradle, &c), Status::Missing(vec!["gradle-9.0-bin".into()]));
    write(&c.gradle.join("wrapper/dists/gradle-9.0-bin/abc/gradle-9.0-bin.zip.ok"), "");
    assert!(matches!(check(&p, Kind::Gradle, &c), Status::Unsure(_)));

    write(&p.join("pnpm-lock.yaml"), "a");
    write(&p.join("node_modules/.pnpm/lock.yaml"), "a");
    write(&p.join("yarn.lock"), "");
    let kinds: Vec<Kind> = find(&[p], &c).iter().map(|p| p.kind).collect();
    assert_eq!(kinds, [Kind::Pnpm, Kind::Gradle]);
}

#[test]
fn a_projects_own_npmrc_can_move_the_cache() {
    let d = tempfile::tempdir().unwrap();
    let (p, c) = (d.path().join("app"), caches(d.path()));
    write(&p.join("package-lock.json"), r#"{"packages":{"node_modules/a":{"version":"1.0.0","integrity":"sha512-AAECAw=="}}}"#);
    write(&p.join("own/_cacache/content-v2/sha512/00/01/0203"), "x");
    assert!(matches!(check(&p, Kind::Npm, &c), Status::Missing(_)));
    write(&p.join(".npmrc"), "cache=own");
    assert_eq!(check(&p, Kind::Npm, &c), Status::Ready);
}

#[test]
fn an_alias_is_downloaded_by_its_real_name() {
    let d = tempfile::tempdir().unwrap();
    let (p, c) = (d.path().join("app"), caches(d.path()));
    write(&p.join("package-lock.json"), r#"{"packages":{"node_modules/short":{"name":"real","version":"1.0.0"}}}"#);
    assert_eq!(check(&p, Kind::Npm, &c), Status::Missing(vec!["real@1.0.0".into()]));
}

#[test]
fn pnpm_ignores_line_endings_but_not_other_changes() {
    let d = tempfile::tempdir().unwrap();
    let (p, c) = (d.path().join("app"), caches(d.path()));
    write(&p.join("pnpm-lock.yaml"), "a: 1\r\nb: 2\r\n");
    assert!(matches!(check(&p, Kind::Pnpm, &c), Status::Missing(_)));
    write(&p.join("node_modules/.pnpm/lock.yaml"), "a: 1\nb: 2\n");
    assert_eq!(check(&p, Kind::Pnpm, &c), Status::Ready);
    write(&p.join("node_modules/.pnpm/lock.yaml"), "a: 1\nb: 3\n");
    assert!(matches!(check(&p, Kind::Pnpm, &c), Status::Unsure(_)));
}

#[test]
fn gradle_kept_inside_the_project() {
    let d = tempfile::tempdir().unwrap();
    let (p, c) = (d.path().join("app"), caches(d.path()));
    write(&p.join("gradle/wrapper/gradle-wrapper.properties"), "distributionBase=PROJECT\ndistributionPath=dists\ndistributionUrl = https\\://x/gradle-9.0-bin.zip\n");
    write(&c.gradle.join("wrapper/dists/gradle-9.0-bin/abc/gradle-9.0-bin.zip.ok"), "");
    assert!(matches!(check(&p, Kind::Gradle, &c), Status::Missing(_)));
    write(&p.join("dists/gradle-9.0-bin/abc/gradle-9.0-bin.zip.ok"), "");
    let Status::Unsure(why) = check(&p, Kind::Gradle, &c) else { panic!() };
    assert_eq!(why.contains("beforecut prove"), cfg!(target_os = "linux"), "{why}");
}

#[test]
fn cargo_never_runs_a_program_the_project_brings() {
    let d = tempfile::tempdir().unwrap();
    let (p, c) = (d.path().join("app"), caches(d.path()));
    write(&p.join("src/main.rs"), "fn main() {}");
    write(&p.join("Cargo.toml"), "[package]\nname='app'\nversion='0.1.0'\nedition='2021'\n");
    write(&p.join("Cargo.lock"), "version = 4\n\n[[package]]\nname = \"app\"\nversion = \"0.1.0\"\n");
    for key in ["rustc", "rustc-wrapper", "rustc-workspace-wrapper"] {
        // If cargo tried to run it, the check would fail.
        write(&p.join(".cargo/config.toml"), &format!("[build]\n{key} = \"./does-not-exist\"\n"));
        assert_eq!(check(&p, Kind::Cargo, &c), Status::Ready, "{key}");
    }
    write(&p.join("rust-toolchain.toml"), "[toolchain]\npath = \"./mine\"\n");
    let Status::Unsure(why) = check(&p, Kind::Cargo, &c) else { panic!() };
    assert!(why.contains("rust-toolchain.toml"), "{why}");
}

#[test]
fn a_search_reports_progress_and_can_be_cancelled() {
    let d = tempfile::tempdir().unwrap();
    let c = caches(d.path());
    for n in 0..20 {
        write(&d.path().join(format!("projects/{n}/yarn.lock")), "");
    }
    let roots = [d.path().join("projects")];
    let last = std::sync::Mutex::new(None);
    let all = find_until(&roots, &c, None, &|p| *last.lock().unwrap() = Some(p));
    assert_eq!((all.projects.len(), all.unreadable, all.unchecked), (20, 0, 0));
    assert!(matches!(*last.lock().unwrap(), Some(Progress::Checking { of: 20, .. })));

    let stop = Cancel::default();
    let some = find_until(&roots, &c, Some(&stop), &|p| {
        if matches!(p, Progress::Checking { .. }) {
            stop.cancel();
        }
    });
    assert_eq!((some.projects.len(), some.unchecked), (0, 20));
}

#[cfg(windows)]
#[test]
fn hidden_folders_are_skipped_like_dot_folders() {
    let d = tempfile::tempdir().unwrap();
    let app_data = d.path().join("AppData");
    write(&app_data.join("tool/yarn.lock"), "");
    let hide = std::process::Command::new("attrib").arg("+h").arg(&app_data).status().unwrap();
    assert!(hide.success());
    assert!(find(&[d.path().into()], &caches(d.path())).is_empty());
    assert_eq!(find(&[app_data], &caches(d.path())).len(), 1);
}
