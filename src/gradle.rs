use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

use crate::project::{Caches, Status};

pub fn check(dir: &Path, caches: &Caches) -> Result<Status> {
    let text = fs::read_to_string(dir.join("gradle/wrapper/gradle-wrapper.properties"))?;
    let url = text.lines().find_map(|l| l.trim().strip_prefix("distributionUrl=")).context("no distributionUrl in the wrapper file")?;
    let file = url.rsplit('/').next().unwrap_or("");
    let name = file.trim_end_matches(".zip");
    let versions = fs::read_dir(caches.gradle.join("wrapper/dists").join(name)).into_iter().flatten().flatten();
    if !versions.into_iter().any(|v| v.path().join(format!("{file}.ok")).exists()) {
        return Ok(Status::Missing(vec![name.to_string()]));
    }
    // Gradle has no lockfile by default, so only a real build can tell.
    Ok(Status::Unsure(format!("{name} is here. For its libraries, run: beforecut prove -- ./gradlew --offline assemble")))
}
