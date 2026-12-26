use std::cell::Cell;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use anyhow::bail;

const LISTS_FILES: &str = "ls-files";

thread_local! {
    static COMMITS_WERE_READ: Cell<bool> = const { Cell::new(false) };
}

pub fn and_whether_it_read_commits<T>(run: impl FnOnce() -> T) -> (T, bool) {
    COMMITS_WERE_READ.set(false);
    let ran = run();
    (ran, COMMITS_WERE_READ.get())
}

pub fn git(root: &Path, args: &[&str]) -> anyhow::Result<Output> {
    if args.first() != Some(&LISTS_FILES) {
        COMMITS_WERE_READ.set(true);
    }
    Ok(crate::start(
        Command::new("git")
            .args(args)
            .current_dir(root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
        "install git",
    )?
    .wait_with_output()?)
}

pub fn read_git(root: &Path, args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let output = git(root, args)?;
    if !output.status.success() {
        bail!(
            "git {} failed in {}, and the lints read what it lists, so run them in a git checkout: {}",
            args.join(" "),
            root.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

pub fn tracked(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    listed(root, &["--cached"])
}

pub fn tracked_and_new(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    listed(root, &["--cached", "--others", "--exclude-standard"])
}

pub fn with_extension(root: &Path, extension: &str) -> anyhow::Result<Vec<PathBuf>> {
    let mut files = tracked_and_new(root)?;
    files.retain(|path| path.extension().is_some_and(|found| found == extension));
    Ok(files)
}

fn listed(root: &Path, which: &[&str]) -> anyhow::Result<Vec<PathBuf>> {
    let listed = read_git(root, &[&[LISTS_FILES, "-z"], which].concat())?;
    let mut files: Vec<PathBuf> = listed
        .split(|byte| *byte == 0)
        .filter(|relative| !relative.is_empty())
        .map(|relative| root.join(OsStr::from_bytes(relative)))
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

pub fn is_source(relative: &Path) -> bool {
    let mut parts = relative.components().map(|part| part.as_os_str());
    matches!(
        (
            parts.next().and_then(|top| top.to_str()),
            parts.next(),
            parts.next().and_then(|dir| dir.to_str())
        ),
        (Some("crates" | "examples"), Some(_), Some("src"))
    )
}

#[cfg(test)]
pub mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::{is_source, with_extension};

    pub fn git(root: &Path, args: &[&str]) -> anyhow::Result<()> {
        let status = Command::new("git")
            .args(["-c", "maintenance.auto=false"])
            .args(args)
            .current_dir(root)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()?;
        anyhow::ensure!(status.success(), "git {args:?} failed");
        Ok(())
    }

    pub struct Checkout(tempfile::TempDir);

    impl Checkout {
        pub fn on_main(files: &[(&str, &str)]) -> Checkout {
            let checkout = Checkout(tempfile::tempdir().unwrap());
            checkout.git(&["init", "-q", "-b", "main"]);
            checkout.git(&["config", "user.name", "Test"]);
            checkout.git(&["config", "user.email", "test@example.com"]);
            for (relative, text) in files {
                checkout.put(relative, text);
            }
            checkout.commit();
            checkout
        }

        pub fn root(&self) -> &Path {
            self.0.path()
        }

        pub fn git(&self, args: &[&str]) {
            git(self.root(), args).unwrap();
        }

        pub fn put(&self, relative: &str, text: &str) {
            let path = self.root().join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        pub fn commit(&self) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", "work"]);
        }
    }

    #[test]
    fn lists_tracked_and_new_files_but_not_ignored_ones() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        git(root, &["init", "-q"])?;
        fs::write(root.join(".gitignore"), "private/\ntarget\n")?;
        for path in [
            "AGENTS.md",
            "docs/harness.md",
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
        git(root, &["add", "AGENTS.md", "docs/harness.md"])?;
        let found: Vec<PathBuf> = with_extension(root, "md")?
            .into_iter()
            .map(|path| path.strip_prefix(root).map(Path::to_path_buf))
            .collect::<Result<_, _>>()?;
        assert_eq!(
            found,
            vec![
                PathBuf::from("AGENTS.md"),
                PathBuf::from("docs/harness.md"),
                PathBuf::from("notes.md"),
            ]
        );
        Ok(())
    }

    #[test]
    fn only_crate_and_example_sources_are_read() {
        assert!(is_source(Path::new("crates/lane/src/run.rs")));
        assert!(is_source(Path::new("examples/toy/src/lib.rs")));
        assert!(!is_source(Path::new("crates/lane/tests/run.rs")));
        assert!(!is_source(Path::new("xtask/src/branch_lint.rs")));
    }
}
