use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::Command;

use anyhow::Context;
use jiff::Timestamp;
use jobs::JobId;
use lane::{JudgedOwnerCheck, StackGateRun};
use serde::Serialize;
use store::Store;
use tracker::{CheckVerdict, CommitTree, LatestCheck, NoVerdictRun, Tracker};

use crate::output::Render;

pub const UPSTREAM: &str = "@{upstream}";
pub const HEAD: &str = "HEAD";
pub const NEVER_FETCHES: (&str, &str) = ("GIT_NO_LAZY_FETCH", "1");

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChecksAt {
    pub asked: String,
    pub commit: String,
    pub checks: Vec<LatestCheck>,
    pub stack_gates: Vec<LatestStackGate>,
    pub owner_checks: Vec<LatestOperatorCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LatestOperatorCheck {
    pub check: String,
    pub command: Vec<String>,
    pub verdict: CheckVerdict,
    pub holds_at: String,
    pub commits_back: u32,
    pub job: JobId,
    pub at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LatestStackGate {
    pub stands_for: Vec<String>,
    pub command: Vec<String>,
    pub verdict: CheckVerdict,
    pub commit: String,
    pub holds_at: String,
    pub commits_back: u32,
    pub job: JobId,
    pub at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GateOfStacks {
    pub check: lane::RunCheck,
    pub stands_for: Vec<String>,
}

impl GateOfStacks {
    pub fn of(gate: &lane::RunCheck, declared_the_same: &[lane::RunCheck]) -> GateOfStacks {
        let mut stands_for = vec![gate.name.clone()];
        for same in declared_the_same {
            if !stands_for.contains(&same.name) {
                stands_for.push(same.name.clone());
            }
        }
        GateOfStacks {
            check: gate.clone(),
            stands_for,
        }
    }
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

pub(crate) fn checks_at(
    store: &mut Store,
    root: &Path,
    rev: &str,
    stack_gates: &[GateOfStacks],
) -> anyhow::Result<ChecksAt> {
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
    let newest_first: Vec<CommitTree<'_>> = commit_trees(&listed).collect();
    let checks = Tracker::new(store).latest_checks(newest_first.iter().copied())?;
    let gates: Vec<lane::RunCheck> = stack_gates.iter().map(|gate| gate.check.clone()).collect();
    let stack_gates = latest_stack_gates(
        root,
        (lane::judged_stack_gates(store, &gates)?, stack_gates),
        &newest_first,
    )?;
    let owner_checks = latest_owner_checks(lane::judged_owner_checks(store)?, &newest_first)?;
    Ok(ChecksAt {
        asked: rev.to_owned(),
        commit,
        checks,
        stack_gates,
        owner_checks,
    })
}

fn latest_owner_checks(
    runs: Vec<JudgedOwnerCheck>,
    newest_first: &[CommitTree<'_>],
) -> anyhow::Result<Vec<LatestOperatorCheck>> {
    let mut first_with: HashMap<&str, (usize, &str)> = HashMap::new();
    for (back, at) in newest_first.iter().enumerate() {
        first_with.entry(at.tree).or_insert((back, at.commit));
    }
    let mut latest: BTreeMap<(String, Vec<String>), LatestOperatorCheck> = BTreeMap::new();
    for run in runs {
        let Some((back, holds_at)) = first_with.get(run.tree.as_str()).copied() else {
            continue;
        };
        let commits_back = u32::try_from(back)?;
        let asked = (run.check.clone(), run.command.clone());
        let newer = latest.get(&asked).is_none_or(|known| {
            commits_back < known.commits_back
                || (commits_back == known.commits_back && run.at >= known.at)
        });
        if newer {
            latest.insert(
                asked,
                LatestOperatorCheck {
                    check: run.check,
                    command: run.command,
                    verdict: run.verdict,
                    holds_at: holds_at.to_owned(),
                    commits_back,
                    job: run.job,
                    at: run.at,
                },
            );
        }
    }
    Ok(latest.into_values().collect())
}

fn commit_trees(listed: &str) -> impl Iterator<Item = CommitTree<'_>> {
    listed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(commit, tree)| CommitTree { commit, tree })
}

fn latest_stack_gates(
    root: &Path,
    (runs, gates): (Vec<StackGateRun>, &[GateOfStacks]),
    newest_first: &[CommitTree<'_>],
) -> anyhow::Result<Vec<LatestStackGate>> {
    let mut first_at: HashMap<&str, usize> = HashMap::new();
    let mut first_with: HashMap<&str, usize> = HashMap::new();
    for (back, at) in newest_first.iter().enumerate() {
        first_at.insert(at.commit, back);
        first_with.entry(at.tree).or_insert(back);
    }
    let elsewhere: Vec<&str> = runs
        .iter()
        .map(|run| run.commit.as_str())
        .filter(|commit| !first_at.contains_key(commit))
        .collect();
    let listed = trees_of(root, &elsewhere)?;
    let files_elsewhere: HashMap<&str, &str> = commit_trees(&listed)
        .map(|at| (at.commit, at.tree))
        .collect();
    let mut latest: BTreeMap<Vec<String>, LatestStackGate> = BTreeMap::new();
    for run in runs {
        let ran_on = run.commit.as_str();
        let files = match first_at.get(ran_on) {
            Some(back) => newest_first.get(*back).map(|at| at.tree),
            None => files_elsewhere.get(ran_on).copied(),
        };
        let Some(back) = files.and_then(|files| first_with.get(files)).copied() else {
            continue;
        };
        let Some(holds_at) = newest_first.get(back) else {
            continue;
        };
        let commits_back = u32::try_from(back)?;
        let newer = latest.get(&run.command).is_none_or(|known| {
            commits_back < known.commits_back
                || (commits_back == known.commits_back && run.at >= known.at)
        });
        if newer {
            latest.insert(
                run.command.clone(),
                LatestStackGate {
                    stands_for: gates
                        .iter()
                        .find(|gate| gate.check.command == run.command)
                        .map(|gate| gate.stands_for.clone())
                        .unwrap_or_default(),
                    command: run.command,
                    verdict: run.verdict,
                    commit: run.commit,
                    holds_at: holds_at.commit.to_owned(),
                    commits_back,
                    job: run.job,
                    at: run.at,
                },
            );
        }
    }
    Ok(latest.into_values().collect())
}

fn trees_of(root: &Path, commits: &[&str]) -> anyhow::Result<String> {
    if commits.is_empty() {
        return Ok(String::new());
    }
    let mut args = vec![
        "rev-list",
        "--no-walk",
        "--ignore-missing",
        "--no-commit-header",
        "--format=%H %T",
    ];
    args.extend(commits);
    git(root, &args)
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
        .env(NEVER_FETCHES.0, NEVER_FETCHES.1)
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

fn place(commit: &str, holds_at: &str, commits_back: u32, none_since: &str) -> String {
    let same_commit = commit == holds_at;
    let ran_on = short(commit);
    let holds_at = short(holds_at);
    let before = commits_before(commits_back);
    match (commits_back, same_commit) {
        (0, true) => String::from("on this commit"),
        (0, false) => format!("for these files, run on {ran_on}"),
        (_, true) => format!("on {holds_at}, {before}{none_since}"),
        (_, false) => {
            format!("for the files of {holds_at}, {before}{none_since}, run on {ran_on}")
        }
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
        if self.checks.is_empty() && self.stack_gates.is_empty() && self.owner_checks.is_empty() {
            return format!(
                "No check has a verdict at {at} ({}) or any commit before it.",
                self.asked
            );
        }
        let mut text = format!("Checks at {at} ({}):\n", self.asked);
        for latest in &self.checks {
            let a_stack_gate_judged_later = self
                .stack_gates
                .iter()
                .any(|gate| gate.commits_back < latest.commits_back);
            let run_with_no_unit_later = self.owner_checks.iter().any(|owners| {
                owners.check == latest.check && owners.commits_back < latest.commits_back
            });
            let none_since = if latest.no_verdict_since.is_some()
                || a_stack_gate_judged_later
                || run_with_no_unit_later
            {
                ""
            } else {
                ", none since"
            };
            let ran_on = place(
                &latest.commit,
                &latest.holds_at,
                latest.commits_back,
                none_since,
            );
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
        for gate in &self.stack_gates {
            text.push_str(&format!(
                "  stack lander's gate, {}: {} {} (job {})\n",
                lane::shell_join(&gate.command),
                gate.verdict.name(),
                place(&gate.commit, &gate.holds_at, gate.commits_back, ""),
                gate.job
            ));
        }
        for owners in &self.owner_checks {
            text.push_str(&format!(
                "  {}, run with no unit as {}: {} {} (job {})\n",
                owners.check,
                lane::shell_join(&owners.command),
                owners.verdict.name(),
                place(&owners.holds_at, &owners.holds_at, owners.commits_back, ""),
                owners.job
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
    use test_services::MadeOnce;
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
        static MADE: MadeOnce = MadeOnce::new();
        std::fs::create_dir(root).unwrap();
        MADE.put_in(root, |root| {
            git(root, &["init", "-q", "-b", "main"]);
            for made in ["one", "two", "three", "four"] {
                std::fs::write(root.join("made.txt"), made).unwrap();
                git(root, &["add", "made.txt"]);
                git(root, &["commit", "-q", "-m", made]);
            }
        })
        .unwrap();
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
        let mut store = crate::commands::open_a_store_of_a_test(
            &temp.path().join("state.db"),
            Uuid::from_u128(1),
        );
        let (tip, tip_tree) = &commits[0];
        let (second, second_tree) = &commits[1];
        let (oldest, oldest_tree) = &commits[3];
        ran(&mut store, oldest, oldest_tree, "pass", 5);
        ran(&mut store, second, second_tree, "no_verdict", 6);
        let line = |store: &mut Store| {
            let at = checks_at(store, &root, "main", &[]).unwrap();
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
        let at = checks_at(&mut store, &root, "main", &[]).unwrap();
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
        let mut store = crate::commands::open_a_store_of_a_test(
            &temp.path().join("state.db"),
            Uuid::from_u128(1),
        );
        let (tip, tip_tree) = &commits[0];
        ran(&mut store, tip, tip_tree, "no_verdict", 5);
        let at = checks_at(&mut store, &root, "main", &[]).unwrap();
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
        let mut store = crate::commands::open_a_store_of_a_test(
            &temp.path().join("state.db"),
            Uuid::from_u128(1),
        );
        ran(&mut store, &head, &tree, "pass", 5);

        let at = checks_at(&mut store, &root, "main", &[]).unwrap();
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
            checks_at(&mut store, &root, "work", &[])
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
        let later = checks_at(&mut store, &root, "main", &[]).unwrap();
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

    fn stack_gate_ran(store: &Store, command: &str, commit: &str, exit: i32, ended_at: i64) {
        let at = Timestamp::from_millisecond(ended_at).unwrap();
        store
            .sql()
            .unwrap()
            .execute(
                "INSERT INTO job (name, tag, state, spec, launched_at, ended_at, ending)
                 VALUES (printf('wf-%032x-%d', 1, ?3), ?1, 'exited', ?2, 0, ?3, ?4)",
                params![
                    lane::stack_gate_job_tag(None, commit, at),
                    serde_json::json!({
                        "command": [command],
                        "dir": "/",
                        "output": "/unread",
                        "memory_max": null,
                        "stop_timeout": "PT1S",
                        "env_names": [],
                    })
                    .to_string(),
                    ended_at,
                    serde_json::json!({ "how": "exited", "code": exit }).to_string(),
                ],
            )
            .unwrap();
    }

    #[test]
    fn a_landed_stacks_gate_is_listed_as_the_stack_landers_and_is_no_pass_of_the_units_check() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let commits = four_commits(&root);
        let mut store = crate::commands::open_a_store_of_a_test(
            &temp.path().join("state.db"),
            Uuid::from_u128(1),
        );
        let (tip, _) = &commits[0];
        let (oldest, oldest_tree) = &commits[3];
        ran(&mut store, oldest, oldest_tree, "pass", 5);
        stack_gate_ran(&store, "suite", oldest, 0, 6);
        let suite = format!("  suite: pass on {}, 3 commits before", short(oldest));
        let gate = "  stack lander's gate, suite: pass";
        let said = |store: &mut Store| -> Vec<String> {
            let at = checks_at(store, &root, "main", &[]).unwrap();
            at.human().lines().skip(1).map(str::to_owned).collect()
        };
        assert_eq!(
            said(&mut store),
            [
                format!("{suite}, none since (unit 1, attempt 1)"),
                format!("{gate} on {}, 3 commits before (job 1)", short(oldest)),
            ],
            "the stack gate judged no later commit"
        );

        stack_gate_ran(&store, "suite", tip, 0, 7);
        assert_eq!(
            said(&mut store),
            [
                format!("{suite} (unit 1, attempt 1)"),
                format!("{gate} on this commit (job 2)"),
            ]
        );
        let at = checks_at(&mut store, &root, "main", &[]).unwrap();
        assert!(at.at_this_commit("suite").is_none());
        let json = serde_json::to_value(&at).unwrap();
        assert_eq!(
            json["stack_gates"],
            serde_json::json!([{
                "stands_for": [],
                "command": ["suite"],
                "verdict": "pass",
                "commit": tip,
                "holds_at": tip,
                "commits_back": 0,
                "job": 2,
                "at": Timestamp::from_millisecond(7).unwrap(),
            }])
        );
    }

    #[test]
    fn a_stack_gate_counts_on_the_same_files_and_only_with_a_verdict_and_in_this_history() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let commits = four_commits(&root);
        let mut store = crate::commands::open_a_store_of_a_test(
            &temp.path().join("state.db"),
            Uuid::from_u128(1),
        );
        let (checked, _) = &commits[0];
        git(&root, &["checkout", "-q", "-b", "other"]);
        std::fs::write(root.join("made.txt"), "elsewhere").unwrap();
        git(&root, &["commit", "-q", "-a", "-m", "elsewhere"]);
        let elsewhere = git(&root, &["rev-parse", "HEAD"]);
        git(&root, &["checkout", "-q", "main"]);
        git(
            &root,
            &["commit", "-q", "--amend", "-m", "the same files again"],
        );
        let gone = "1234567890123456789012345678901234567890";
        for (commit, exit, at) in [(&*elsewhere, 0, 5), (gone, 0, 6), (checked, 126, 7)] {
            stack_gate_ran(&store, "suite", commit, exit, at);
        }
        let last = |store: &mut Store| {
            let at = checks_at(store, &root, "main", &[]).unwrap();
            at.human().lines().last().unwrap().to_owned()
        };
        assert!(last(&mut store).starts_with("No check has a verdict at"));

        stack_gate_ran(&store, "suite", checked, 0, 8);
        stack_gate_ran(&store, "suite", checked, 1, 9);
        assert_eq!(
            last(&mut store),
            format!(
                "  stack lander's gate, suite: fail for these files, run on {} (job 5)",
                short(checked)
            )
        );
    }

    #[test]
    fn a_check_run_with_no_unit_is_listed_apart_where_its_files_are_and_ends_none_since() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        let commits = four_commits(&root);
        let mut store = crate::commands::open_a_store_of_a_test(
            &temp.path().join("state.db"),
            Uuid::from_u128(1),
        );
        let (second, second_tree) = &commits[1];
        let (oldest, oldest_tree) = &commits[3];
        ran(&mut store, oldest, oldest_tree, "pass", 5);
        let ran_as = |store: &Store, command: &str, (on, ended_on): (&str, &str), exit, at| {
            stack_gate_ran(store, "unread", oldest, exit, at);
            let sql = store.sql().unwrap();
            sql.execute(
                "INSERT INTO owner_check_run
                   (job, session, check_name, command, time_limit_ms, started_on, verdict, ended_on)
                 VALUES (?1, 's', 'suite', ?5, 1000, ?2, ?3, ?4)",
                params![
                    sql.last_insert_rowid(),
                    on,
                    if exit == 0 { "pass" } else { "fail" },
                    ended_on,
                    command
                ],
            )
            .unwrap();
        };
        let ran_with_no_unit = |store: &Store, files: (&str, &str), exit, at| {
            ran_as(store, "[\"suite\"]", files, exit, at);
        };
        let elsewhere = "1234567890123456789012345678901234567890";
        let edited = format!("{second_tree}+{{\"edited\":[\"sub\"]}}");
        for (on, ended_on, at) in [
            (elsewhere, elsewhere, 6),
            (second_tree, elsewhere, 7),
            (&edited, &edited, 8),
        ] {
            ran_with_no_unit(&store, (on, ended_on), 0, at);
        }
        let at = checks_at(&mut store, &root, "main", &[]).unwrap();
        assert_eq!(at.owner_checks, []);
        assert!(at.human().contains("3 commits before, none since"));

        ran_with_no_unit(&store, (second_tree, second_tree), 0, 9);
        ran_with_no_unit(&store, (second_tree, elsewhere), 1, 10);
        ran_with_no_unit(&store, (oldest_tree, oldest_tree), 0, 11);
        let at = checks_at(&mut store, &root, "main", &[]).unwrap();
        assert!(!at.human().contains("none since"), "{}", at.human());
        assert_eq!(
            at.human().lines().last().unwrap(),
            format!(
                "  suite, run with no unit as suite: fail on {}, 1 commit before (job 5)",
                short(second)
            )
        );

        let one_target = "[\"suite\",\"one\"]";
        ran_as(&store, one_target, (second_tree, second_tree), 0, 12);
        let at = checks_at(&mut store, &root, "main", &[]).unwrap();
        let verdicts: Vec<_> = at
            .owner_checks
            .iter()
            .map(|latest| (latest.command.len(), latest.verdict))
            .collect();
        assert_eq!(
            verdicts,
            [(1, CheckVerdict::Fail), (2, CheckVerdict::Pass)],
            "a target's pass stands beside the check's failure, not in its place"
        );
    }
}
