use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

const STATUS_AND_SPACE: usize = 3;

pub fn changed(tree: &Path, start: &str, inputs: &[(&str, &str)]) -> Result<Vec<String>, String> {
    unless_another_tree_answers(tree)?;
    let gathered = lane::gathered_dir(Path::new(""));
    let inputs: Vec<(PathBuf, &str)> = inputs
        .iter()
        .map(|(name, text)| (gathered.join(name), *text))
        .collect();
    let ignore = gathered.join(".gitignore");
    let harness_wrote = |path: &Path| path == ignore || inputs.iter().any(|(at, _)| at == path);
    let since_start = git(tree, &["diff", "--name-only", "--no-renames", start, "--"])?;
    let status = [
        "status",
        "--porcelain",
        "--no-renames",
        "--untracked-files=all",
        "--ignored",
    ];
    let now = git(tree, &status)?;
    let mut changed: BTreeSet<String> = since_start.lines().map(String::from).collect();
    changed.extend(
        now.lines()
            .filter_map(|line| line.get(STATUS_AND_SPACE..))
            .filter(|path| !harness_wrote(Path::new(path)))
            .map(String::from),
    );
    for (input, text) in &inputs {
        if !std::fs::read(tree.join(input)).is_ok_and(|now| now == text.as_bytes()) {
            changed.insert(input.display().to_string());
        }
    }
    if git(tree, &["rev-parse", "HEAD"])?.trim() != start {
        changed.insert(String::from("HEAD"));
    }
    Ok(changed.into_iter().collect())
}

pub fn restore(tree: &Path, start: &str) -> Result<(), String> {
    unless_another_tree_answers(tree)?;
    git(tree, &["checkout", "-q", "--force", "--detach", start])?;
    git(tree, &["clean", "-q", "-f", "-f", "-d", "-x"])?;
    Ok(())
}

fn unless_another_tree_answers(tree: &Path) -> Result<(), String> {
    let top = git(tree, &["rev-parse", "--show-toplevel"])?;
    let is_its_own = match (tree.canonicalize(), Path::new(top.trim()).canonicalize()) {
        (Ok(tree), Ok(top)) => tree == top,
        _ => false,
    };
    if is_its_own {
        Ok(())
    } else {
        Err(format!(
            "{} is no work tree any more, and git there would act on {}: requeue the unit, whose next attempt makes a new one",
            tree.display(),
            top.trim()
        ))
    }
}

fn git(tree: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .current_dir(tree)
        .args(["-c", "core.quotePath=false"])
        .args(args)
        .output()
        .map_err(|error| format!("cannot run git: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {} failed in {}: {}",
            args.join(" "),
            tree.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use wf::anyhow::{Error, Result, ensure};

    use super::*;
    use crate::issue_work::ASSIGNMENT;

    const ISSUE: &str = "{}";

    struct Fixture {
        dir: tempfile::TempDir,
        start: String,
    }

    impl Fixture {
        fn new() -> Result<Fixture> {
            let mut fixture = Fixture {
                dir: tempfile::tempdir()?,
                start: String::new(),
            };
            fixture.runs("git init -q . && echo ignored > .gitignore && echo one > kept")?;
            fixture.runs("git add -A && git commit -q -m start")?;
            fixture.gathers()?;
            fixture.start = git(fixture.at(), &["rev-parse", "HEAD"])
                .map_err(Error::msg)?
                .trim()
                .to_owned();
            Ok(fixture)
        }

        fn at(&self) -> &Path {
            self.dir.path()
        }

        fn gathers(&self) -> Result<()> {
            let gathered = lane::gathered_dir(self.at());
            std::fs::create_dir_all(&gathered)?;
            std::fs::write(gathered.join(".gitignore"), "*\n")?;
            std::fs::write(gathered.join(ASSIGNMENT), ISSUE)?;
            Ok(())
        }

        fn runs(&self, script: &str) -> Result<()> {
            let ran = Command::new("sh")
                .args(["-ec", script])
                .current_dir(self.at())
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .envs(["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"].map(|name| (name, "test")))
                .envs(["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"].map(|name| (name, "t@localhost")))
                .output()?;
            ensure!(ran.status.success(), "{script}: {ran:?}");
            Ok(())
        }

        fn changed(&self) -> Result<Vec<String>> {
            changed(self.at(), &self.start, &[(ASSIGNMENT, ISSUE)]).map_err(Error::msg)
        }
    }

    #[test]
    fn every_change_a_reader_can_leave_is_named_and_undone() -> Result<()> {
        let fixture = Fixture::new()?;
        assert_eq!(fixture.changed()?, [""; 0]);
        for (script, named) in [
            ("echo two > kept", vec!["kept"]),
            ("rm kept", vec!["kept"]),
            ("echo note > new", vec!["new"]),
            ("echo note > ignored", vec!["ignored"]),
            ("echo note > .wf-gathered/note", vec![".wf-gathered/note"]),
            (
                "echo note >> .wf-gathered/assignment.json",
                vec![".wf-gathered/assignment.json"],
            ),
            (
                "echo two > kept && git commit -qam two",
                vec!["HEAD", "kept"],
            ),
            (
                "git checkout -q -b mine && git commit -q --allow-empty -m mine",
                vec!["HEAD"],
            ),
        ] {
            fixture.runs(script)?;
            assert_eq!(fixture.changed()?, named, "{script}");
            restore(fixture.at(), &fixture.start).map_err(Error::msg)?;
            fixture.gathers()?;
            assert_eq!(fixture.changed()?, [""; 0], "{script}");
        }
        Ok(())
    }

    #[test]
    fn a_tree_that_lost_its_git_file_never_has_the_checkout_around_it_restored() -> Result<()> {
        let fixture = Fixture::new()?;
        fixture.runs("mkdir ignored && echo mine > kept")?;
        let inside = fixture.at().join("ignored");
        for refused in [
            changed(&inside, &fixture.start, &[(ASSIGNMENT, ISSUE)]).map(|_| ()),
            restore(&inside, &fixture.start),
        ] {
            assert!(refused.is_err_and(|why| why.contains("no work tree any more")));
        }
        assert_eq!(
            std::fs::read_to_string(fixture.at().join("kept"))?,
            "mine\n"
        );
        Ok(())
    }
}
