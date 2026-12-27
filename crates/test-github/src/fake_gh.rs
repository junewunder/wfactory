#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use jiff::Timestamp;
use lane::{Clock, Gh, VirtualClock, WordsFrom};
use serde_json::{Value, json};

const PROJECT: &str = "github.com/o/r";
const FIRST_ISSUE: u64 = 101;
const ROLES_BY_RANK: [(&str, &str); 6] = [
    ("none", "none"),
    ("read", "read"),
    ("triage", "read"),
    ("write", "write"),
    ("maintain", "write"),
    ("admin", "admin"),
];

pub struct Place {
    pub dir: PathBuf,
    pub origin: PathBuf,
    pub clock: Arc<VirtualClock>,
}

impl Place {
    fn state(&self) -> PathBuf {
        state_in(&self.dir)
    }
}

pub fn state_in(dir: &Path) -> PathBuf {
    dir.join("gh")
}

#[derive(Clone)]
pub struct FakeGh {
    pub state: PathBuf,
    pub origin: PathBuf,
    pub program: PathBuf,
    pub patience: Duration,
    pub words_from: WordsFrom,
    pub clock: Arc<VirtualClock>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoesWrong {
    KillsTheCaller,
    Refuses,
    LosesTheAnswer,
}

impl GoesWrong {
    fn at_call(self, nth: usize) -> String {
        let how = match self {
            GoesWrong::KillsTheCaller => "kills the caller after call",
            GoesWrong::Refuses => "refuses call",
            GoesWrong::LosesTheAnswer => "loses the answer to call",
        };
        format!("{how} {nth}")
    }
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
    pub fn new(place: impl Into<Place>) -> FakeGh {
        let place = place.into();
        let program = place.dir.join("fake-gh");
        crate::install(&program, &place.state(), &place.origin).unwrap();
        let fake = FakeGh::installed(place, program);
        fake.gives_role("keeper", "write", "write");
        fake
    }

    pub fn installed(place: Place, program: PathBuf) -> FakeGh {
        let state = place.state();
        std::fs::create_dir_all(state.join("pr")).unwrap();
        std::fs::write(state.join("calls"), "").unwrap();
        let gh = FakeGh {
            state,
            origin: place.origin,
            program,
            patience: Duration::from_secs(30),
            words_from: WordsFrom::Everyone,
            clock: place.clock,
        };
        gh.now(gh.clock.now());
        gh
    }

    pub fn now(&self, now: Timestamp) {
        std::fs::write(self.state.join("now"), now.to_string()).unwrap();
    }

    pub fn signed_in_as(&self, login: &str) -> FakeGh {
        let program = self.program.with_file_name(format!("gh-{login}"));
        crate::install_naming(&program, &[&self.state, &self.origin], Some(login)).unwrap();
        FakeGh {
            program,
            ..self.clone()
        }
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

    pub fn has_account(&self, login: &str, kind: &str) {
        let at = self.state.join("profiles");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join(login), kind).unwrap();
    }

    pub fn gives_role(&self, login: &str, role: &str, like: &str) {
        self.has_account(login, "User");
        let rank = ROLES_BY_RANK.iter().position(|(name, _)| *name == like);
        let rank = rank.unwrap_or_else(|| panic!("{like} is no role GitHub has built in"));
        let has = |role: usize| rank >= role;
        let answer = json!({
            "permission": ROLES_BY_RANK[rank].1,
            "role_name": role,
            "user": {"login": login, "type": "User", "permissions": {
                "pull": has(1), "triage": has(2), "push": has(3), "maintain": has(4), "admin": has(5),
            }},
        });
        let at = self.state.join("accounts");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join(login), answer.to_string()).unwrap();
    }

    pub fn takes_from_fork(&self, owner: &str, fork: &Path) {
        let at = self.state.join("forks");
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join(owner), fork.display().to_string()).unwrap();
        std::fs::write(self.state.join("project"), PROJECT).unwrap();
    }

    pub fn viewer_has(&self, permission: &str) {
        std::fs::write(self.state.join("viewer-permission"), permission).unwrap();
    }

    pub fn refuses_permissions(&self, saying: &str) {
        std::fs::write(self.state.join("refuse-permission"), saying).unwrap();
    }

    pub fn refuses_own_permission(&self, saying: &str) {
        std::fs::write(self.state.join("refuse-own-permission"), saying).unwrap();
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

    fn remark(&self, number: u64, id: &str, text: &str) -> Value {
        let at = self.clock.now().to_string();
        json!({
            "id": id,
            "url": format!("https://github.test/o/r/pull/{number}#{id}"),
            "body": text,
            "createdAt": at,
            "submittedAt": at,
            "lastEditedAt": null,
            "state": "COMMENTED",
            "author": {"login": "keeper", "__typename": "User"},
        })
    }

    fn keeps_remark(&self, number: u64, kind: &str, id: &str, remark: &Value) {
        let at = self.pr(number).join(format!("remarks-{kind}"));
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join(id), remark.to_string()).unwrap();
    }

    pub fn commented(&self, number: u64, id: &str, text: &str) {
        self.keeps_remark(number, "comments", id, &self.remark(number, id, text));
    }

    pub fn edited_comment(&self, number: u64, id: &str, text: &str) {
        let mut remark = self.remark(number, id, text);
        remark["lastEditedAt"] = remark["createdAt"].clone();
        self.keeps_remark(number, "comments", id, &remark);
    }

    pub fn reviewed_in_words(&self, number: u64, id: &str, text: &str) {
        self.keeps_remark(number, "reviews", id, &self.remark(number, id, text));
    }

    pub fn commented_on_a_line(&self, number: u64, id: &str, text: &str, is_resolved: bool) {
        let comment = self.remark(number, id, text);
        let thread = json!({
            "id": format!("T_{id}"),
            "isResolved": is_resolved,
            "isOutdated": false,
            "path": "greeting.txt",
            "line": 1,
            "originalLine": 1,
            "subjectType": "LINE",
            "comments": [comment],
        });
        self.keeps_remark(number, "threads", id, &thread);
    }

    fn said_by(&self, login: &str, id: &str, body: &str) -> Value {
        let author = json!({"login": login, "__typename": "User"});
        let who = format!(r#""author":{author},"editor":null,"lastEditedAt":null"#);
        self.written(id, &who);
        let now = std::fs::read_to_string(self.state.join("now")).unwrap();
        json!({
            "id": id,
            "body": body,
            "url": format!("https://github.test/o/r/{id}"),
            "state": "COMMENTED",
            "createdAt": now,
            "submittedAt": now,
            "lastEditedAt": null,
            "author": author,
        })
    }

    pub fn list_of(&self, number: u64, file: &str) -> Vec<Value> {
        match std::fs::read_to_string(self.pr(number).join(file)) {
            Ok(list) => serde_json::from_str(&list).unwrap(),
            Err(_) => Vec::new(),
        }
    }

    fn adds(&self, number: u64, file: &str, one: Value) {
        let mut list = self.list_of(number, file);
        list.push(one);
        std::fs::write(self.pr(number).join(file), Value::from(list).to_string()).unwrap();
    }

    pub fn comments_as(&self, login: &str, number: u64, body: &str) {
        let nth = self.list_of(number, "comments").len();
        let said = self.said_by(login, &format!("IC_{login}_{number}_{nth}"), body);
        self.adds(number, "comments", said);
    }

    pub fn reviews_a_line_as(
        &self,
        login: &str,
        number: u64,
        (path, line): (&str, u64),
        body: &str,
    ) {
        let nth = self.list_of(number, "threads").len();
        let named = format!("{login}_{number}_{nth}");
        let mut review = self.said_by(login, &format!("PRR_{named}"), "");
        review["commit"] = json!({"oid": self.head_of(number)});
        self.adds(number, "reviews", review);
        let said = self.said_by(login, &format!("PRRC_{named}"), body);
        let thread = json!({
            "id": format!("PRRT_{named}"),
            "isResolved": false,
            "isOutdated": false,
            "path": path,
            "line": line,
            "originalLine": line,
            "subjectType": "LINE",
            "comments": [said],
        });
        self.adds(number, "threads", thread);
    }

    pub fn goes_wrong(&self, how: GoesWrong, at_call: usize) {
        std::fs::write(self.state.join("fault"), how.at_call(at_call)).unwrap();
    }

    pub fn went_wrong(&self, how: GoesWrong, at_call: usize) -> bool {
        let went_wrong = std::fs::read_to_string(self.state.join("known/went-wrong"));
        went_wrong.is_ok_and(|told| told == how.at_call(at_call))
    }

    pub fn times_asked(&self) -> usize {
        let asked = std::fs::metadata(self.state.join("known/asked"));
        asked.map_or(0, |asked| usize::try_from(asked.len()).unwrap())
    }

    pub fn calls_that_changed_something(&self) -> Vec<usize> {
        let changed = std::fs::read_to_string(self.state.join("known/changed")).unwrap_or_default();
        changed.lines().map(|nth| nth.parse().unwrap()).collect()
    }

    pub fn holds_issues(&self) -> PathBuf {
        let held = self.state.join("issue");
        std::fs::create_dir_all(&held).unwrap();
        held
    }

    pub fn issue_opened(&self, title: &str, body: &str, labels: &[&str]) -> u64 {
        let held = self.holds_issues();
        let number = FIRST_ISSUE + std::fs::read_dir(&held).unwrap().count() as u64;
        let labels: Vec<Value> = labels.iter().map(|name| json!({ "name": name })).collect();
        let issue = json!({
            "number": number,
            "title": title,
            "body": body,
            "state": "OPEN",
            "url": format!("https://github.test/o/r/issues/{number}"),
            "labels": labels,
            "assignees": [],
            "createdAt": self.clock.now().to_string(),
        });
        std::fs::write(held.join(number.to_string()), issue.to_string()).unwrap();
        number
    }

    pub fn issue(&self, number: u64) -> Value {
        let held = self.state.join("issue").join(number.to_string());
        serde_json::from_str(&std::fs::read_to_string(held).unwrap()).unwrap()
    }

    pub fn comments_on(&self, number: u64) -> Vec<String> {
        std::fs::read_to_string(self.state.join(format!("issue_comments-{number}")))
            .unwrap_or_default()
            .lines()
            .map(|said| serde_json::from_str(said).unwrap())
            .collect()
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
                panic!(
                    "pull request {number} is not open yet: name its branch with the unit's branch"
                )
            })
            .trim()
            .to_owned()
    }

    pub fn head_of(&self, number: u64) -> String {
        let owner = self.pr_file(number, "head_owner");
        let of_a_fork = std::fs::read_to_string(self.state.join("forks").join(&owner));
        let repository = match of_a_fork {
            Ok(fork) if !owner.is_empty() => PathBuf::from(fork),
            _ => self.origin.clone(),
        };
        let branch = format!("refs/heads/{}", self.branch_of(number));
        if let Ok(head) = std::fs::read_to_string(repository.join(&branch)) {
            return head.trim().to_owned();
        }
        let head = std::process::Command::new("git")
            .arg("--git-dir")
            .arg(&repository)
            .args(["rev-parse", &branch])
            .output()
            .unwrap();
        assert!(head.status.success(), "git rev-parse: {head:?}");
        String::from_utf8(head.stdout).unwrap().trim().to_owned()
    }

    pub fn run(&self, args: &[&str]) -> String {
        let ran = std::process::Command::new(&self.program)
            .args(args)
            .env("GH_REPO", PROJECT)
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
        let now = self.clock.now();
        std::fs::write(
            at.join(context.replace('/', "-")),
            format!(
                r#"{{"__typename":"StatusContext","context":"{context}","state":"{state}","targetUrl":"","startedAt":"{now}"}}"#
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
