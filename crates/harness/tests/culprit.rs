#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use support::{World, answers, git, told_each};
use synthetic::{CHECK, Kind, Plan, Script};

const BROKEN: &str = "broken";

struct Branch {
    world: World,
    passed: String,
}

struct Found {
    state: String,
    note: String,
    gated: Vec<String>,
}

impl Branch {
    fn new(gate: &str) -> Branch {
        let world = World::new();
        let passed = git(&world.repo(), &["rev-parse", "HEAD"]);
        let branch = Branch { world, passed };
        branch.gates_with(gate);
        branch
    }

    fn holding(script: &Script, dir: &Path) -> Branch {
        let mut branch = Branch::new(&format!("exec {}", CHECK.join(" ")));
        let made = script.create_repository_in(dir).unwrap();
        let repo = branch.world.repo();
        let remote = made.remote.to_str().unwrap();
        git(&repo, &["remote", "set-url", "origin", remote]);
        git(&repo, &["fetch", "-q", "origin"]);
        git(&repo, &["reset", "-q", "--hard", "origin/main"]);
        branch.passed = made.base_commit;
        branch
    }

    fn gates_with(&self, gate: &str) {
        self.world.installs(
            "cargo",
            &format!(
                "git rev-parse HEAD >> '{}'\n{gate}",
                self.gated_at().display()
            ),
        );
    }

    fn gated_at(&self) -> PathBuf {
        self.world.at("gated")
    }

    fn commits(&self, subject: &str, file: &str) -> String {
        let repo = self.world.repo();
        std::fs::write(repo.join(file), subject).unwrap();
        git(&repo, &["add", "--all"]);
        git(&repo, &["commit", "-q", "-m", subject]);
        git(&repo, &["rev-parse", "HEAD"])
    }

    fn sixteen_commits_failing_from_the_eleventh(&self) -> Vec<String> {
        (1..=16)
            .map(|at| {
                let file = if at == 11 {
                    String::from(BROKEN)
                } else {
                    format!("file-{at}")
                };
                self.commits(&format!("Change {at}"), &file)
            })
            .collect()
    }

    fn records_the_pass(&self) {
        answers(self.world.usual(&[
            "--json",
            "tracker",
            "add",
            "gated before",
            "--kind",
            "issue",
        ]));
        let commit = &self.passed;
        let tree = git(
            &self.world.repo(),
            &["rev-parse", &format!("{commit}^{{tree}}")],
        );
        let input = json!({"name": "xtask_check", "command": ["cargo", "xtask", "check"], "commit": commit});
        let result = json!({"check": "xtask_check", "tree": tree, "verdict": "pass"});
        rusqlite::Connection::open(self.world.at("state").join("state.db"))
            .unwrap()
            .execute_batch(&format!(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (1, 1, 0, 'check', '{input}', 0);
                 UPDATE effect SET result = '{result}', ended_at = 5;"
            ))
            .unwrap();
    }

    fn records_a_stack_gate(&self, commit: &str, ending: &Value) {
        answers(self.world.usual(&["--json", "tracker", "list"]));
        let state = self.world.at("state");
        let tag = format!("stack-lander:run1:{commit}:1");
        let spec = json!({
            "command": ["cargo", "--locked", "xtask", "check"],
            "dir": self.world.repo(),
            "output": state.join("stack-gate.out"),
            "memory_max": null,
            "stop_timeout": "PT10S",
            "env_names": [],
        });
        rusqlite::Connection::open(state.join("state.db"))
            .unwrap()
            .execute(
                "INSERT INTO job (name, tag, state, spec, launched_at, ended_at, ending)
                 VALUES (?1, ?2, 'exited', ?3, 0, 5, ?4)",
                rusqlite::params![
                    format!("stack-gate-{}", &commit[..12]),
                    tag,
                    spec.to_string(),
                    ending.to_string()
                ],
            )
            .unwrap();
    }

    fn finds(&self, args: &[&str]) -> Found {
        git(&self.world.repo(), &["push", "-q", "origin", "main"]);
        let queued = answers(
            self.world
                .usual(&[&["--json", "find-culprit"], args].concat()),
        );
        let unit = queued["unit"].to_string();
        let mut session = self.world.usual(&["mcp"]);
        session
            .env_remove("T3CODE_THREAD_ID")
            .env("CLAUDE_CODE_SESSION_ID", "an-owners-session");
        let take = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "take", "arguments": {"unit": unit, "wait_seconds": 200}},
        });
        let said = told_each(session, &[take]);
        let shown = answers(self.world.usual(&["--json", "tracker", "show", &unit]));
        let note = shown["transitions"]
            .as_array()
            .and_then(|all| all.last())
            .and_then(|last| last["note"].as_str())
            .unwrap_or_else(|| panic!("{shown:#}\n{said:?}"));
        Found {
            state: shown["unit"]["state"].as_str().unwrap().to_owned(),
            note: note.to_owned(),
            gated: std::fs::read_to_string(self.gated_at())
                .unwrap_or_default()
                .lines()
                .map(String::from)
                .collect(),
        }
    }
}

fn named(subject: &str, commit: &str) -> String {
    format!("{subject} ({})", &commit[..12])
}

fn gate() -> String {
    format!("test ! -e {BROKEN}")
}

#[test]
fn the_eleventh_of_sixteen_commits_is_named_after_at_most_five_gate_runs() {
    let branch = Branch::new(&gate());
    branch.records_the_pass();
    let commits = branch.sixteen_commits_failing_from_the_eleventh();
    let found = branch.finds(&[]);
    assert_eq!(found.state, "done", "{}", found.note);
    assert!(
        found.note.contains(&format!(
            "The first commit that fails xtask_check is {}, found in {} gate runs.",
            named("Change 11", &commits[10]),
            found.gated.len()
        )),
        "{}",
        found.note
    );
    assert!(found.gated.len() <= 5, "{:?}", found.gated);
}

#[test]
fn the_search_starts_at_the_stack_landers_passing_gate_and_gates_nothing_at_or_before_it() {
    let branch = Branch::new(&gate());
    branch.records_the_pass();
    let commits = branch.sixteen_commits_failing_from_the_eleventh();
    branch.records_a_stack_gate(&commits[7], &json!({"how": "exited", "code": 0}));
    branch.records_a_stack_gate(&commits[8], &json!({"how": "out_of_memory"}));
    let found = branch.finds(&[]);
    assert!(
        found.note.contains(&format!(
            "The first commit that fails xtask_check is {}, found in {} gate runs.",
            named("Change 11", &commits[10]),
            found.gated.len()
        )),
        "{}",
        found.note
    );
    assert!(found.gated.len() <= 3, "{:?}", found.gated);
    for commit in &found.gated {
        assert!(commits[8..].contains(commit), "{commit} was gated");
    }
}

#[test]
fn a_bound_of_two_runs_leaves_the_first_and_last_commit_still_in_doubt() {
    let branch = Branch::new(&gate());
    branch.records_the_pass();
    let commits = branch.sixteen_commits_failing_from_the_eleventh();
    let found = branch.finds(&["--runs", "2"]);
    assert!(
        found.note.contains(&format!(
            "After 2 gate runs, the first commit that fails xtask_check is one of 4, from {} to {}.",
            named("Change 9", &commits[8]),
            named("Change 12", &commits[11])
        )),
        "{}",
        found.note
    );
    assert_eq!(found.gated.len(), 2);
}

#[test]
fn a_gate_killed_at_a_commit_does_not_make_it_the_first_that_fails() {
    let branch = Branch::new(&gate());
    branch.records_the_pass();
    let commits = branch.sixteen_commits_failing_from_the_eleventh();
    let killed_at = &commits[7];
    branch.gates_with(&format!(
        "if [ \"$(git rev-parse HEAD)\" = {killed_at} ]; then kill -9 $$; fi\n{}",
        gate()
    ));
    let found = branch.finds(&[]);
    assert_eq!(
        found.gated.first(),
        Some(killed_at),
        "the search starts there"
    );
    assert!(
        found.note.contains(&format!(
            "The first commit that fails xtask_check is {}, found in {} gate runs.",
            named("Change 11", &commits[10]),
            found.gated.len()
        )),
        "{}",
        found.note
    );
}

#[test]
fn the_second_merge_of_a_breaking_pair_is_named_by_its_title_and_number() {
    let dir = tempfile::tempdir().unwrap();
    let script = Script::generate(&Plan {
        seed: 7,
        independent: 5,
        breaking_pairs: 1,
        ..Plan::default()
    });
    let branch = Branch::holding(&script, dir.path());
    branch.records_the_pass();
    let repo = branch.world.repo();
    let mut merged: Vec<_> = Vec::new();
    let mut culprit = None;
    let mut commits_of_branches = Vec::new();
    for (change, number) in script.changes().iter().zip(101..) {
        git(&repo, &["checkout", "-q", "-b", "work", &branch.passed]);
        commits_of_branches.push(change.commit(&repo).unwrap());
        git(&repo, &["checkout", "-q", "main"]);
        let subject = format!("Merge pull request #{number} from o/{}", change.id);
        git(
            &repo,
            &[
                "merge",
                "-q",
                "--no-ff",
                "-m",
                &subject,
                "-m",
                &change.title,
                "work",
            ],
        );
        git(&repo, &["branch", "-q", "-D", "work"]);
        if let Kind::Breaks { with } = &change.kind
            && merged.contains(&with)
        {
            culprit = Some(format!("{} (#{number})", change.title));
        }
        merged.push(&change.id);
    }
    let culprit = culprit.expect("the script merges both of a breaking pair");
    let found = branch.finds(&[]);
    assert!(
        found.note.contains(&format!(
            "The first commit that fails xtask_check is {culprit}, "
        )),
        "{}",
        found.note
    );
    for commit in &commits_of_branches {
        assert!(!found.note.contains(&commit[..12]), "{}", found.note);
        assert!(
            !found.gated.contains(commit),
            "a branch's commit {commit} was gated"
        );
    }
}

#[test]
fn a_branch_with_no_recorded_pass_is_told_to_the_owner_and_gates_nothing() {
    let branch = Branch::new(&gate());
    branch.sixteen_commits_failing_from_the_eleventh();
    let found = branch.finds(&[]);
    assert_eq!(found.state, "stuck");
    assert!(
        found.note.contains("no first-parent ancestor of the tip") && found.gated.is_empty(),
        "{}",
        found.note
    );
}

#[test]
fn a_search_of_no_runs_is_refused() {
    let branch = Branch::new(&gate());
    let refused = branch
        .world
        .usual(&["find-culprit", "--runs", "0"])
        .output()
        .unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    let listed: Value = answers(branch.world.usual(&["--json", "tracker", "list"]));
    assert!(!listed.to_string().contains("culprit"), "{listed}");
}
