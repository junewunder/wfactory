use std::path::Path;
use std::process::Command;

use anyhow::Context;
use serde::Serialize;
use store::Store;
use tracker::{CommitTree, LatestCheck, Tracker};

use crate::output::Render;

pub const UPSTREAM: &str = "@{upstream}";
pub const HEAD: &str = "HEAD";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChecksAt {
    pub asked: String,
    pub commit: String,
    pub checks: Vec<LatestCheck>,
}

impl ChecksAt {
    pub fn check(&self, name: &str) -> Option<&LatestCheck> {
        self.checks.iter().find(|latest| latest.check == name)
    }

    pub fn at_this_commit(&self, name: &str) -> Option<&LatestCheck> {
        self.check(name).filter(|latest| latest.commits_back == 0)
    }
}

pub fn checks_at(store: &mut Store, root: &Path, rev: &str) -> anyhow::Result<ChecksAt> {
    let commit = resolve(root, rev)?.with_context(|| {
        format!(
            "{rev:?} does not resolve to a commit in {}: name a branch, tag or commit id that git rev-parse finds there",
            root.display()
        )
    })?;
    let listed = git(
        root,
        &[
            "rev-list",
            "--topo-order",
            "--no-commit-header",
            "--format=%H %T",
            &commit,
        ],
    )?;
    let newest_first = listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(commit, tree)| CommitTree { commit, tree });
    let checks = Tracker::new(store).latest_checks(newest_first)?;
    Ok(ChecksAt {
        asked: rev.to_owned(),
        commit,
        checks,
    })
}

pub fn default_at(root: &Path, factory_branch: Option<&str>) -> anyhow::Result<String> {
    if let Some(branch) = factory_branch {
        return Ok(branch.to_owned());
    }
    Ok(String::from(match resolve(root, UPSTREAM)? {
        Some(_) => UPSTREAM,
        None => HEAD,
    }))
}

pub fn resolve(root: &Path, rev: &str) -> anyhow::Result<Option<String>> {
    let output = Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{rev}^{{commit}}"))
        .current_dir(root)
        .output()
        .with_context(|| format!("cannot run git in {}", root.display()))?;
    let commit = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Ok((output.status.success() && !commit.is_empty()).then_some(commit))
}

fn git(root: &Path, args: &[&str]) -> anyhow::Result<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .with_context(|| format!("cannot run git in {}", root.display()))?;
    if !output.status.success() {
        anyhow::bail!(
            "git {} in {} failed: {}",
            args.join(" "),
            root.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

impl Render for ChecksAt {
    fn human(&self) -> String {
        let at = short(&self.commit);
        if self.checks.is_empty() {
            return format!(
                "No check has a verdict at {at} ({}) or any commit before it.",
                self.asked
            );
        }
        let mut text = format!("Checks at {at} ({}):\n", self.asked);
        for latest in &self.checks {
            let holds_at = short(&latest.holds_at);
            let ran_on = short(&latest.commit);
            let same_commit = latest.commit == latest.holds_at;
            let ran_on = match (latest.commits_back, same_commit) {
                (0, true) => String::from("on this commit"),
                (0, false) => format!("for these files, run on {ran_on}"),
                (1, true) => format!("on {holds_at}, 1 commit before, none since"),
                (back, true) => format!("on {holds_at}, {back} commits before, none since"),
                (1, false) => format!(
                    "for the files of {holds_at}, 1 commit before, none since, run on {ran_on}"
                ),
                (back, false) => format!(
                    "for the files of {holds_at}, {back} commits before, none since, run on {ran_on}"
                ),
            };
            text.push_str(&format!(
                "  {}: {} {ran_on} (unit {}, attempt {})\n",
                latest.check,
                latest.verdict.name(),
                latest.unit,
                latest.attempt
            ));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jiff::Timestamp;
    use rusqlite::params;
    use store::Store;
    use tracker::{CheckVerdict, Tracker};
    use uuid::Uuid;

    use super::{checks_at, short};
    use crate::output::Render;

    fn git(dir: &Path, args: &[&str]) -> String {
        let identity = [
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@localhost",
            "-c",
            "commit.gpgsign=false",
        ];
        super::git(dir, &[&identity, args].concat())
            .unwrap()
            .trim()
            .to_owned()
    }

    fn passed(store: &mut Store, commit: &str, tree: &str) {
        Tracker::new(store)
            .add("checked", "", "unit", Timestamp::UNIX_EPOCH)
            .unwrap();
        let input = serde_json::json!({ "name": "suite", "command": ["suite"], "commit": commit });
        let result = serde_json::json!({ "check": "suite", "tree": tree, "verdict": "pass" });
        let sql = store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'check', ?1, 0)",
            params![input.to_string()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?1, ended_at = 5",
            params![result.to_string()],
        )
        .unwrap();
    }

    #[test]
    fn a_pass_on_a_head_holds_at_the_merge_with_the_same_files_and_names_the_head() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "base"]);
        git(&root, &["checkout", "-q", "-b", "work"]);
        std::fs::write(root.join("made.txt"), "made").unwrap();
        git(&root, &["add", "made.txt"]);
        git(&root, &["commit", "-q", "-m", "work"]);
        let head = git(&root, &["rev-parse", "HEAD"]);
        let tree = git(&root, &["rev-parse", "HEAD^{tree}"]);
        git(&root, &["checkout", "-q", "main"]);
        git(&root, &["merge", "-q", "--no-ff", "-m", "merge", "work"]);
        let merge = git(&root, &["rev-parse", "HEAD"]);
        let mut store = Store::open(&temp.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        passed(&mut store, &head, &tree);

        let at = checks_at(&mut store, &root, "main").unwrap();
        let suite = at.at_this_commit("suite").unwrap();
        assert_eq!(suite.verdict, CheckVerdict::Pass);
        assert_eq!((&suite.commit, &suite.holds_at), (&head, &merge));
        assert_eq!(
            at.human().lines().last().unwrap(),
            format!(
                "  suite: pass for these files, run on {} (unit 1, attempt 1)",
                short(&head)
            )
        );
        assert!(
            checks_at(&mut store, &root, "work")
                .unwrap()
                .human()
                .contains("suite: pass on this commit")
        );

        git(
            &root,
            &["commit", "-q", "--allow-empty", "-m", "same files"],
        );
        std::fs::write(root.join("made.txt"), "changed").unwrap();
        git(&root, &["commit", "-q", "-a", "-m", "other files"]);
        let same_files = git(&root, &["rev-parse", "HEAD~1"]);
        let later = checks_at(&mut store, &root, "main").unwrap();
        assert!(later.at_this_commit("suite").is_none());
        assert_eq!(
            later.human().lines().last().unwrap(),
            format!(
                "  suite: pass for the files of {}, 1 commit before, none since, run on {} (unit 1, attempt 1)",
                short(&same_files),
                short(&head)
            )
        );
    }
}
