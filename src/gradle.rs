use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use crate::project::{Caches, Status};

pub fn check(dir: &Path, caches: &Caches) -> Result<Status> {
    let text = fs::read_to_string(dir.join("gradle/wrapper/gradle-wrapper.properties"))?;
    let setting = |name: &str| text.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim() == name).map(|(_, v)| v.trim());
    let url = setting("distributionUrl").context("no distributionUrl in the wrapper file")?;
    let file = url.rsplit('/').next().unwrap_or("");
    let name = file.trim_end_matches(".zip");
    // A wrapper can also keep Gradle inside the project.
    let base = if setting("distributionBase") == Some("PROJECT") { dir } else { &caches.gradle };
    let versions = fs::read_dir(base.join(setting("distributionPath").unwrap_or("wrapper/dists")).join(name)).into_iter().flatten().flatten();
    if !versions.into_iter().any(|v| v.path().join(format!("{file}.ok")).exists()) {
        return Ok(Status::Missing(vec![name.to_string()]));
    }
    // Gradle has no lockfile by default, so only a real build can tell.
    Ok(Status::Unsure(format!("{name} is here. {}", libraries())))
}

/// Only Linux can really take the network away from one program.
fn libraries() -> &'static str {
    if cfg!(target_os = "linux") {
        "For its libraries, run: beforecut prove -- ./gradlew --offline assemble"
    } else if cfg!(windows) {
        r"To try its libraries, run in its folder while you are online: .\gradlew.bat --offline assemble. If that fails, run it once without --offline"
    } else {
        "To try its libraries, run in its folder while you are online: ./gradlew --offline assemble. If that fails, run it once without --offline"
    }
}
