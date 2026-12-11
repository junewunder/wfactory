use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

pub fn with_extension(root: &Path, extension: &str) -> anyhow::Result<Vec<PathBuf>> {
    let output = Command::new("git")
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .current_dir(root)
        .output()
        .context("cannot run git ls-files: the lints read the files git tracks or would track")?;
    if !output.status.success() {
        bail!(
            "git ls-files failed in {}: {}",
            root.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let listed = String::from_utf8(output.stdout).context("git ls-files gave a non-UTF-8 path")?;
    let mut files: Vec<PathBuf> = listed
        .split('\0')
        .filter(|relative| !relative.is_empty())
        .map(|relative| root.join(relative))
        .filter(|path| path.extension().is_some_and(|found| found == extension))
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::with_extension;

    fn git(root: &Path, args: &[&str]) -> anyhow::Result<()> {
        let status = Command::new("git").args(args).current_dir(root).status()?;
        anyhow::ensure!(status.success(), "git {args:?} failed");
        Ok(())
    }

    #[test]
    fn lists_tracked_and_new_files_but_not_ignored_ones() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        git(root, &["init", "-q"])?;
        fs::write(root.join(".gitignore"), "private/\ntarget\n")?;
        for path in [
            "AGENTS.md",
            "docs/decisions.md",
            "notes.md",
            "private/names.md",
            "target/doc.md",
            "src/main.rs",
        ] {
            let path = root.join(path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, "x")?;
        }
        git(root, &["add", "AGENTS.md", "docs/decisions.md"])?;
        let found: Vec<PathBuf> = with_extension(root, "md")?
            .into_iter()
            .map(|path| path.strip_prefix(root).map(Path::to_path_buf))
            .collect::<Result<_, _>>()?;
        assert_eq!(
            found,
            vec![
                PathBuf::from("AGENTS.md"),
                PathBuf::from("docs/decisions.md"),
                PathBuf::from("notes.md"),
            ]
        );
        Ok(())
    }
}
