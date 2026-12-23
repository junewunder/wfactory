use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Error;
use crate::library::write_library;

pub struct Seeded {
    pub origin: PathBuf,
    pub repo: PathBuf,
}

pub fn seed(dir: &Path) -> Result<Seeded, Error> {
    std::fs::create_dir_all(dir)?;
    let origin = dir.join("origin.git");
    let repo = dir.join("repo");
    git(dir, &["init", "-q", "--bare", "-b", "main", "origin.git"])?;
    git(dir, &["clone", "-q", "origin.git", "repo"])?;
    std::fs::write(repo.join(".gitignore"), ".wf/\n__pycache__/\n")?;
    write_library(&repo)?;
    git(&repo, &["symbolic-ref", "HEAD", "refs/heads/main"])?;
    git(&repo, &["add", "-A"])?;
    git(&repo, &["commit", "-q", "-m", "seed the Python library"])?;
    git(&repo, &["push", "-q", "origin", "main"])?;
    Ok(Seeded { origin, repo })
}

fn git(dir: &Path, args: &[&str]) -> Result<(), Error> {
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=py-to-rs-seed",
            "-c",
            "user.email=py-to-rs-seed@localhost",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|error| format!("git: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "git {} in {}: {}",
        args.join(" "),
        dir.display(),
        String::from_utf8_lossy(&output.stderr).trim()
    )
    .into())
}
