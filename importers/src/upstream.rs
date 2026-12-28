//! The pinned upstream sources in `upstream.toml`, and fetching them.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Upstream {
    pub apple: GitSource,
    pub windows: ZipSource,
    pub chrome: GitSource,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitSource {
    pub repository: String,
    pub rev: String,
    /// Only check out this directory.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZipSource {
    pub url: String,
    pub sha256: String,
    /// Whether upstream descriptions may be copied into definitions.
    #[serde(default)]
    pub descriptions: bool,
}

impl Upstream {
    pub fn read(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("could not read {}: {error}", path.display()))?;
        toml::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
    }
}

/// Checks out `source` at its pinned revision under `cache/name`, reusing an
/// existing checkout when it is already at that revision.
pub fn git_checkout(source: &GitSource, cache: &Path, name: &str) -> Result<PathBuf, String> {
    let dir = cache.join(name);
    let marker = dir.join(".mattrax-rev");
    if std::fs::read_to_string(&marker).is_ok_and(|rev| rev == source.rev) {
        return Ok(dir);
    }
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|error| error.to_string())?;
    }
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    git(&dir, &["init", "--quiet"])?;
    git(&dir, &["remote", "add", "origin", &source.repository])?;
    if let Some(path) = &source.path {
        git(&dir, &["sparse-checkout", "set", "--no-cone", path])?;
    }
    git(
        &dir,
        &[
            "fetch",
            "--quiet",
            "--depth",
            "1",
            "--filter=blob:none",
            "origin",
            &source.rev,
        ],
    )?;
    git(&dir, &["checkout", "--quiet", "FETCH_HEAD"])?;
    std::fs::write(&marker, &source.rev).map_err(|error| error.to_string())?;
    Ok(dir)
}

/// Downloads `source`, checks its SHA-256 and extracts it under `cache/name`.
pub fn download_zip(source: &ZipSource, cache: &Path, name: &str) -> Result<PathBuf, String> {
    let dir = cache.join(name);
    let archive = cache.join(format!("{name}.zip"));
    let extracted = dir.join(&source.sha256);
    if extracted.exists() {
        return Ok(extracted);
    }
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    run(Command::new("curl")
        .args(["--fail", "--silent", "--location", "--output"])
        .arg(&archive)
        .arg(&source.url))?;
    let bytes = std::fs::read(&archive).map_err(|error| error.to_string())?;
    let actual = format!("{:x}", Sha256::digest(&bytes));
    if actual != source.sha256 {
        return Err(format!(
            "{} has SHA-256 {actual}, but upstream.toml pins {}",
            source.url, source.sha256
        ));
    }
    run(Command::new("unzip")
        .args(["-q", "-o"])
        .arg(&archive)
        .arg("-d")
        .arg(&extracted))?;
    Ok(extracted)
}

fn git(dir: &Path, args: &[&str]) -> Result<(), String> {
    run(Command::new("git").current_dir(dir).args(args))
}

fn run(command: &mut Command) -> Result<(), String> {
    let status = command
        .status()
        .map_err(|error| format!("could not run {command:?}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{command:?} failed with {status}"))
    }
}
