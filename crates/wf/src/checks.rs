use std::path::Path;
use std::process::Command;

use anyhow::Context;
use jiff::Timestamp;
use serde::Serialize;
use store::Store;
use tracker::{CheckVerdict, CommitTree, LatestCheck, NoVerdictRun, Tracker};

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
        self.check(name)
            .filter(|latest| latest.verdict.is_some() && latest.commits_back == 0)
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

fn commits_before(back: u32) -> String {
    match back {
        1 => String::from("1 commit before"),
        _ => format!("{back} commits before"),
    }
}

fn ran_since(run: &NoVerdictRun, verdict_at: Timestamp) -> String {
    let when = if run.at < verdict_at {
        "an earlier"
    } else {
        "a later"
    };
    let ran_on = short(&run.commit);
    let holds_at = short(&run.holds_at);
    let before = commits_before(run.commits_back);
    let place = match (run.commits_back, run.commit == run.holds_at) {
        (0, true) => String::from("this commit"),
        (0, false) => format!("{ran_on}, for these files,"),
        (_, true) => format!("{ran_on}, {before},"),
        (_, false) => format!("{ran_on}, for the files of {holds_at}, {before},"),
    };
    format!(
        "; {when} run on {place} gave no verdict (unit {}, attempt {})",
        run.unit, run.attempt
    )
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
            let before = commits_before(latest.commits_back);
            let none_since = match latest.no_verdict_since {
                Some(_) => "",
                None => ", none since",
            };
            let ran_on = match (latest.commits_back, same_commit) {
                (0, true) => String::from("on this commit"),
                (0, false) => format!("for these files, run on {ran_on}"),
                (_, true) => format!("on {holds_at}, {before}{none_since}"),
                (_, false) => {
                    format!("for the files of {holds_at}, {before}{none_since}, run on {ran_on}")
                }
            };
            let since = latest
                .no_verdict_since
                .as_ref()
                .map(|run| ran_since(run, latest.at))
                .unwrap_or_default();
            text.push_str(&format!(
                "  {}: {} {ran_on} (unit {}, attempt {}){since}\n",
                latest.check,
                latest.verdict.map_or("no verdict", CheckVerdict::name),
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

    fn ran(store: &mut Store, commit: &str, tree: &str, verdict: &str, ended_at: i64) {
        Tracker::new(store)
            .add("checked", "", "unit", Timestamp::UNIX_EPOCH)
            .unwrap();
        let input = serde_json::json!({ "name": "suite", "command": ["suite"], "commit": commit });
        let result = serde_json::json!({ "check": "suite", "tree": tree, "verdict": verdict });
        let sql = store.sql().unwrap();
        sql.execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             VALUES (1, 1, (SELECT count(*) FROM effect), 'check', ?1, 0)",
            params![input.to_string()],
        )
        .unwrap();
        sql.execute(
            "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = ?3",
            params![result.to_string(), ended_at, sql.last_insert_rowid()],
        )
        .unwrap();
    }

    fn four_commits(root: &Path) -> Vec<(String, String)> {
        std::fs::create_dir(root).unwrap();
        git(root, &["init", "-q", "-b", "main"]);
        for made in ["one", "two", "three", "four"] {
            std::fs::write(root.join("made.txt"), made).unwrap();
            git(root, &["add", "made.txt"]);
            git(root, &["commit", "-q", "-m", made]);
        }
        git(root, &["log", "--format=%H %T"])
            .lines()
            .map(|line| line.split_once(' ').unwrap())
            .map(|(commit, tree)| (commit.to_owned(), tree.to_owned()))
            .collect()
    }

    #[test]
    fn a_later_run_with_no_verdict_is_said_beside_the_pass_before_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let commits = four_commits(&root);
        let mut store = Store::open(&temp.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        let (tip, tip_tree) = &commits[0];
        let (second, second_tree) = &commits[1];
        let (oldest, oldest_tree) = &commits[3];
        ran(&mut store, oldest, oldest_tree, "pass", 5);
        ran(&mut store, second, second_tree, "no_verdict", 6);
        let line = |store: &mut Store| {
            let at = checks_at(store, &root, "main").unwrap();
            at.human().lines().last().unwrap().to_owned()
        };
        assert_eq!(
            line(&mut store),
            format!(
                "  suite: pass on {}, 3 commits before (unit 1, attempt 1); a later run on {}, 1 commit before, gave no verdict (unit 1, attempt 1)",
                short(oldest),
                short(second)
            )
        );

        ran(&mut store, tip, tip_tree, "no_verdict", 7);
        assert_eq!(
            line(&mut store),
            format!(
                "  suite: pass on {}, 3 commits before (unit 1, attempt 1); a later run on this commit gave no verdict (unit 1, attempt 1)",
                short(oldest)
            )
        );
        let at = checks_at(&mut store, &root, "main").unwrap();
        assert!(at.at_this_commit("suite").is_none());
        let json = serde_json::to_value(&at).unwrap();
        let suite = &json["checks"][0];
        assert_eq!(suite["verdict"], "pass");
        assert_eq!(suite["commits_back"], 3);
        assert_eq!(
            suite["no_verdict_since"],
            serde_json::json!({
                "commit": tip,
                "tree": tip_tree,
                "holds_at": tip,
                "commits_back": 0,
                "unit": 1,
                "attempt": 1,
                "at": Timestamp::from_millisecond(7).unwrap(),
            })
        );

        ran(&mut store, oldest, oldest_tree, "fail", 8);
        assert_eq!(
            line(&mut store),
            format!(
                "  suite: fail on {}, 3 commits before (unit 1, attempt 1); an earlier run on this commit gave no verdict (unit 1, attempt 1)",
                short(oldest)
            ),
            "the tip's run is on a newer commit but ended before the fail"
        );
    }

    #[test]
    fn a_check_with_only_runs_without_a_verdict_is_listed_and_is_no_verdict_at_this_commit() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let commits = four_commits(&root);
        let mut store = Store::open(&temp.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        let (tip, tip_tree) = &commits[0];
        ran(&mut store, tip, tip_tree, "no_verdict", 5);
        let at = checks_at(&mut store, &root, "main").unwrap();
        assert!(at.check("suite").is_some());
        assert!(at.at_this_commit("suite").is_none());
        assert_eq!(
            at.human().lines().last().unwrap(),
            "  suite: no verdict on this commit (unit 1, attempt 1)"
        );
        let json = serde_json::to_value(&at).unwrap();
        let suite = json["checks"][0].as_object().unwrap();
        assert_eq!(suite["verdict"], serde_json::Value::Null);
        assert_eq!(suite["commit"], tip.as_str());
        assert_eq!(suite["no_verdict_since"], serde_json::Value::Null);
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
        ran(&mut store, &head, &tree, "pass", 5);

        let at = checks_at(&mut store, &root, "main").unwrap();
        let suite = at.at_this_commit("suite").unwrap();
        assert_eq!(suite.verdict, Some(CheckVerdict::Pass));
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
