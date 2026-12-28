use std::fs;
use std::path::Path;

use beforecut::project::{Caches, Kind, Status, check, find};

fn caches(root: &Path) -> Caches {
    let sub = |n: &str| root.join("caches").join(n);
    Caches { cargo_home: sub("cargo"), npm: sub("npm"), bun: sub("bun"), gradle: sub("gradle"), targets: vec![] }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn npm_uses_cache_or_node_modules_and_skips_other_platforms() {
    let d = tempfile::tempdir().unwrap();
    let (p, c) = (d.path().join("app"), caches(d.path()));
    // sha512-AAEC is not a real digest, but the cache layout only depends on the bytes.
    write(&p.join("package-lock.json"), r#"{"lockfileVersion":3,"packages":{"":{},
        "node_modules/a":{"version":"1.0.0","integrity":"sha512-AAECAw==","resolved":"https://x/a.tgz"},
        "node_modules/@s/b":{"version":"2.0.0","integrity":"sha512-BAUGBw=="},
        "node_modules/win":{"version":"1.0.0","os":["win32"],"optional":true}}}"#);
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
    write(&p.join("bun.lock"), r#"{"lockfileVersion": 1, "workspaces": { "": { "name": "app", "dependencies": { "a": "1", "mine": "*" } } }, "packages": {
        "a": ["a@1.0.0", "", { "dependencies": { "@s/b": "2" }, "optionalDependencies": { "wasm": "1", "inside": "1" } }, "sha512-x"],
        "wasm": ["wasm@1.0.0", "", { "cpu": "none", "dependencies": { "only-wasm": "1" } }, "sha512-x"],
        "inside": ["inside@1.0.0", "", { "bundled": true, "dependencies": { "deep": "1" } }, "sha512-x"],
        "deep": ["deep@1.0.0", "", {}, "sha512-x"],
        "only-wasm": ["only-wasm@1.0.0", "", {}, "sha512-x"],
        "@s/b": ["@s/b@2.0.0", "", { "os": "linux" }, "sha512-x"],
        "mine": ["mine@workspace:packages/mine"],
    }}"#);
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
