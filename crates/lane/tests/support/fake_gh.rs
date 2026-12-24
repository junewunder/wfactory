use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use lane::{Clock, Gh, VirtualClock, WordsFrom};

use super::Harness;

#[derive(Clone)]
pub struct FakeGh {
    pub state: PathBuf,
    pub origin: PathBuf,
    pub program: PathBuf,
    pub patience: Duration,
    pub words_from: WordsFrom,
    pub clock: Arc<VirtualClock>,
}

pub fn fork_opens_from(gh_state: &Path, branch: &str, body: &str, checks: &str) -> u64 {
    let opened = gh_state.join("pr");
    let number = std::fs::read_dir(&opened).unwrap().count() as u64 + 1;
    let head = "f".repeat(40);
    let at = opened.join(number.to_string());
    std::fs::create_dir_all(&at).unwrap();
    for (file, text) in [
        ("branch", branch),
        ("state", "OPEN"),
        ("merge_commit", ""),
        ("title", "from a fork"),
        ("body", body),
        ("fork", &head),
        (&format!("checks.{head}"), checks),
    ] {
        std::fs::write(at.join(file), text).unwrap();
    }
    number
}

impl FakeGh {
    pub fn new(harness: &Harness) -> FakeGh {
        let state = harness.dir.path().join("gh");
        std::fs::create_dir_all(state.join("pr")).unwrap();
        std::fs::write(state.join("calls"), "").unwrap();
        let program = harness.dir.path().join("fake-gh");
        test_github::install(&program, &state, &harness.origin).unwrap();
        let gh = FakeGh {
            state,
            origin: harness.origin.clone(),
            program,
            patience: Duration::from_secs(30),
            words_from: WordsFrom::Everyone,
            clock: harness.clock.clone(),
        };
        gh.now(harness.clock.now());
        gh
    }

    pub fn now(&self, now: Timestamp) {
        std::fs::write(self.state.join("now"), now.to_string()).unwrap();
    }

    pub fn shared(&self) -> Gh {
        Gh {
            program: self.program.clone(),
            backoff: lane::Backoff {
                file: Some(self.state.join("github.json")),
                first_wait: Duration::from_millis(20),
                longest_wait: Duration::from_millis(40),
                patience: self.patience,
                spread: Duration::ZERO,
            },
            words_from: self.words_from,
            ..Gh::on(self.clock.clone())
        }
    }

    pub fn gh(&self) -> Gh {
        Gh {
            program: self.program.clone(),
            ..Gh::on(self.clock.clone())
        }
    }

    pub fn written(&self, id: &str, by: &str) {
        let at = self.state.join("written");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join(id), by).unwrap();
    }

    pub fn decides_on_reviews(&self, number: u64, decision: &str) {
        std::fs::write(self.pr(number).join("review_decision"), decision).unwrap();
    }

    pub fn asks_for_reviews_by(&self, number: u64, user: &str, team: &str) {
        let asked = format!(
            r#"[{{"__typename":"User","login":"{user}"}},{{"__typename":"Team","name":"A team","slug":"{team}"}}]"#
        );
        std::fs::write(self.pr(number).join("review_requests"), asked).unwrap();
    }

    pub fn reviewed_by(&self, number: u64, login: &str, state: &str) {
        let head = self.head_of(number);
        let id = format!("PRR_{login}");
        self.written(
            &id,
            &format!(
                r#""author":{{"login":"{login}","__typename":"User"}},"editor":null,"lastEditedAt":null"#
            ),
        );
        let review = format!(
            r#"[{{"id":"{id}","author":{{"login":"{login}"}},"body":"I looked","state":"{state}","commit":{{"oid":"{head}"}}}}]"#
        );
        std::fs::write(self.pr(number).join("reviews"), review).unwrap();
    }

    pub fn hook_before(&self, command: &str, script: &str) {
        let hook = self.state.join(format!("before-{command}"));
        os::write_program(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
    }

    pub fn ran_hook_before(&self, command: &str) -> bool {
        self.state.join(format!("before-{command}.ran")).exists()
    }

    pub fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.state.join("calls"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    pub fn called(&self, start: &str) -> usize {
        self.calls()
            .iter()
            .filter(|call| call.starts_with(start))
            .count()
    }

    pub fn pull_requests(&self) -> Vec<u64> {
        let mut found: Vec<u64> = std::fs::read_dir(self.state.join("pr"))
            .unwrap()
            .map(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .parse()
                    .unwrap()
            })
            .collect();
        found.sort_unstable();
        found
    }

    pub fn on_branch(&self, branch: &str) -> Vec<u64> {
        self.pull_requests()
            .into_iter()
            .filter(|number| self.branch_of(*number) == branch)
            .collect()
    }

    pub fn pr(&self, number: u64) -> PathBuf {
        self.state.join("pr").join(number.to_string())
    }

    pub fn pr_file(&self, number: u64, file: &str) -> String {
        std::fs::read_to_string(self.pr(number).join(file))
            .unwrap_or_default()
            .trim()
            .to_owned()
    }

    pub fn is_draft(&self, number: u64) -> bool {
        self.pr(number).join("draft").exists()
    }

    pub fn branch_of(&self, number: u64) -> String {
        std::fs::read_to_string(self.pr(number).join("branch"))
            .unwrap_or_else(|_| {
                panic!("pull request {number} is not open yet: name its branch with harness.store_branch(unit)")
            })
            .trim()
            .to_owned()
    }

    pub fn head_of(&self, number: u64) -> String {
        super::git(
            &self.origin,
            &[
                "rev-parse",
                &format!("refs/heads/{}", self.branch_of(number)),
            ],
        )
    }

    pub fn run(&self, args: &[&str]) -> String {
        let ran = std::process::Command::new(&self.program)
            .args(args)
            .output()
            .unwrap();
        assert!(ran.status.success(), "gh {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    pub fn owner_merges(&self, number: u64, method: &str) {
        self.run(&["pr", "merge", &number.to_string(), method]);
    }

    pub fn checks_on_head(&self, number: u64, checks: &str) {
        std::fs::write(
            self.pr(number)
                .join(format!("checks.{}", self.head_of(number))),
            checks,
        )
        .unwrap();
    }

    pub fn merge_commit(&self, number: u64) -> String {
        self.pr_file(number, "merge_commit")
    }

    pub fn notices_pushed_merges(&self) {
        std::fs::write(self.state.join("notices-pushed-merges"), "").unwrap();
    }

    pub fn holds_until_all_are_green(&self, name: &str, branches: &[String]) {
        let held = self.state.join("held");
        std::fs::create_dir_all(&held).unwrap();
        std::fs::write(held.join(name), branches.join("\n") + "\n").unwrap();
    }

    pub fn has_not_noticed_pushed_merges(&self) {
        let _ = std::fs::remove_file(self.state.join("notices-pushed-merges"));
    }

    pub fn state_of(&self, number: u64) -> String {
        self.notices_what_was_pushed();
        self.pr_file(number, "state")
    }

    pub fn notices_what_was_pushed(&self) {
        self.run(&["api", "rate_limit"]);
    }

    pub fn opened(&self, branch: &str, title: &str) -> u64 {
        let number = std::fs::read_dir(self.state.join("pr")).unwrap().count() as u64 + 1;
        let at = self.pr(number);
        std::fs::create_dir_all(&at).unwrap();
        let created = std::fs::read_to_string(self.state.join("now")).unwrap();
        for (file, text) in [
            ("branch", branch),
            ("state", "OPEN"),
            ("merge_commit", ""),
            ("title", title),
            ("body", ""),
            ("created", &created),
        ] {
            std::fs::write(at.join(file), text).unwrap();
        }
        number
    }

    pub fn has_status(&self, head: &str, context: &str, state: &str) {
        let at = self.state.join("statuses").join(head);
        std::fs::create_dir_all(&at).unwrap();
        let state = state.to_uppercase();
        std::fs::write(
            at.join(context.replace('/', "-")),
            format!(
                r#"{{"__typename":"StatusContext","context":"{context}","state":"{state}","targetUrl":""}}"#
            ),
        )
        .unwrap();
    }

    pub fn status(&self, head: &str, context: &str, state: &str) {
        self.run(&[
            "api",
            &format!("repos/{{owner}}/{{repo}}/statuses/{head}"),
            "-f",
            &format!("state={state}"),
            "-f",
            &format!("context={context}"),
        ]);
    }
}
