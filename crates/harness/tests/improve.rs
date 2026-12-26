#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use support::{answers, git, succeeds, wfactory};
use test_github::{FakeGh, Place};
use wf::{Value, json};

const SLOW: &str = r#"quillonctl rebuild private-ledger notes/plan --word=hush-hush "Brightwell ledger" "\bInkpot\b|Quillon""#;

#[allow(clippy::disallowed_methods)]
fn now() -> jiff::Timestamp {
    jiff::Timestamp::now()
}

struct Checkout {
    dir: tempfile::TempDir,
    config: tempfile::TempDir,
}

impl Checkout {
    fn with_a_slow_command() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
            config: tempfile::tempdir().unwrap(),
        };
        let ignored = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.gitignore");
        std::fs::copy(ignored, checkout.root().join(".gitignore")).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["add", ".gitignore"],
            &["commit", "-q", "-m", "seed"],
        ] {
            git(&checkout.root(), args);
        }
        let folder = checkout
            .config
            .path()
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(&checkout.root()));
        std::fs::create_dir_all(&folder).unwrap();
        for n in 0..6 {
            let path = folder.join(format!("s{n}.jsonl"));
            std::fs::write(path, checkout.session(&format!("s{n}"))).unwrap();
        }
        checkout
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn session(&self, name: &str) -> String {
        let ended = now() - jiff::SignedDuration::from_hours(24);
        let began = ended - jiff::SignedDuration::from_mins(5);
        let line = |kind: &str, at: jiff::Timestamp, content: Value| {
            json!({
                "type": kind, "uuid": format!("{name}-{kind}"), "sessionId": name,
                "timestamp": at.to_string(), "isSidechain": false, "entrypoint": "cli",
                "cwd": self.root(), "message": {"model": "a-model", "content": [content]},
            })
        };
        let asked =
            json!({"type": "tool_use", "id": name, "name": "Bash", "input": {"command": SLOW}});
        let answered = json!({"type": "tool_result", "tool_use_id": name, "content": "done"});
        format!(
            "{}\n{}\n",
            line("assistant", began, asked),
            line("user", ended, answered)
        )
    }

    fn improve(&self, args: &[&str]) -> Command {
        let mut command = wfactory(self.dir.path());
        command
            .arg("improve")
            .args(args)
            .current_dir(self.dir.path())
            .env(lane::CONFIG_DIR_VAR, self.config.path());
        command
    }

    fn next(&self) -> Value {
        answers(self.improve(&["next", "--json"]))
    }

    fn id(&self) -> String {
        self.next()["suggestion"]["id"].as_str().unwrap().to_owned()
    }

    fn changed(&self) -> String {
        git(
            &self.root(),
            &["status", "--porcelain", "--untracked-files=all"],
        )
    }

    fn refused(&self, args: &[&str]) -> String {
        let output = self.improve(args).output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        String::from_utf8(output.stderr).unwrap()
    }
}

#[test]
fn next_says_what_recurs_what_it_cost_and_what_the_fix_costs_and_changes_nothing() {
    let checkout = Checkout::with_a_slow_command();
    let said = String::from_utf8(succeeds(checkout.improve(&["next"])).stdout).unwrap();
    for part in [
        "What recurs: ",
        "How often: 6 times in 6 sessions",
        "What it cost: about 31m",
        "What the fix will cost: ",
        "The draft:",
        "improve decline ",
        "Open issues were not looked at: ",
    ] {
        assert!(said.contains(part), "no {part:?} in {said}");
    }
    assert_eq!(checkout.changed(), "");
}

#[test]
fn a_no_is_kept_in_the_tracked_file_without_a_word_of_a_session_and_holds() {
    let checkout = Checkout::with_a_slow_command();
    let id = checkout.id();
    let private = checkout.root().join("notes/plan").display().to_string();
    for why in [
        "quillonctl is slow on purpose",
        "private-ledger is slow on purpose",
        "The plan is slow on purpose",
        "What is in notes/plan is slow on purpose",
        "It has to say hush-hush each time",
        private.as_str(),
        "  ",
        "one\ntwo",
    ] {
        checkout.refused(&["decline", &id, "--why", why]);
        assert_eq!(checkout.changed(), "", "{why}");
    }
    succeeds(checkout.improve(&["decline", &id, "--why", "It is slow on purpose."]));
    assert_eq!(checkout.changed(), format!("?? {}", improve::FILE));
    let kept = std::fs::read_to_string(checkout.root().join(improve::FILE)).unwrap();
    assert!(kept.contains(&id) && kept.contains("It is slow on purpose."));
    let root = checkout.root().display().to_string();
    for word in [
        "quillonctl",
        "rebuild",
        "ledger",
        "plan",
        "hush",
        "s0",
        root.as_str(),
    ] {
        assert!(!kept.contains(word), "{word} in {kept}");
    }
    let after = checkout.next();
    assert_eq!(after["suggestion"], Value::Null);
    assert_eq!(after["answered"]["declined"], 1);
}

#[test]
fn a_decline_can_repeat_an_ordinary_word_of_a_quoted_argument_but_not_its_name() {
    let checkout = Checkout::with_a_slow_command();
    let id = checkout.id();
    for name in ["Brightwell", "Inkpot", "Quillon"] {
        let why = format!("{name} is slow on purpose");
        let said = checkout.refused(&["decline", &id, "--why", &why]);
        assert!(said.contains("say why in other words"), "{said}");
        assert_eq!(checkout.changed(), "", "{why}");
    }

    let why = "The ledger is slow on purpose.";
    succeeds(checkout.improve(&["decline", &id, "--why", why]));
    let kept = std::fs::read_to_string(checkout.root().join(improve::FILE)).unwrap();
    assert!(kept.contains(why) && !kept.contains("Brightwell"), "{kept}");
}

#[test]
fn accept_leaves_the_draft_and_the_answer_for_the_person_to_commit() {
    let checkout = Checkout::with_a_slow_command();
    let head = git(&checkout.root(), &["rev-parse", "HEAD"]);
    let id = checkout.id();
    let accepted = answers(checkout.improve(&["accept", &id, "--json"]));
    let draft = Path::new(accepted["draft"].as_str().unwrap());
    assert!(draft.starts_with(checkout.root().join(improve::DRAFTS)));
    let changed = checkout.changed();
    let changed: Vec<&str> = changed.lines().collect();
    assert_eq!(changed.len(), 3, "{changed:?}");
    assert!(changed.iter().all(|line| {
        line.starts_with("?? improvement-drafts/") || *line == "?? improvements.toml"
    }));
    assert_eq!(git(&checkout.root(), &["rev-parse", "HEAD"]), head);
    assert_eq!(checkout.next()["answered"]["accepted"], 1);
    let again = checkout.refused(&["accept", &id]);
    assert!(again.contains("accepted already"), "{again}");
}

#[test]
fn a_pattern_an_open_unit_names_is_passed_over_and_later_needs_a_day_to_come() {
    let checkout = Checkout::with_a_slow_command();
    let id = checkout.id();
    let past = checkout.refused(&["later", &id, "--until", "2020-01-01"]);
    assert!(past.contains("give a later day"), "{past}");
    let unknown = checkout.refused(&["later", "command:00000000", "--until", "2999-01-01"]);
    assert!(unknown.contains("improve next shows"), "{unknown}");
    wf::add_unit(
        &checkout.root().join(".wf"),
        &format!("End {id}"),
        "",
        "fix",
    )
    .unwrap();
    let after = checkout.next();
    assert_eq!(after["suggestion"], Value::Null);
    let by = after["passed_over"][0]["covered_by"].as_str().unwrap();
    assert!(by.starts_with("the open unit "), "{by}");
}

#[test]
fn an_open_issue_on_github_that_names_a_pattern_covers_it_unless_a_stranger_wrote_it() {
    let checkout = Checkout::with_a_slow_command();
    let id = checkout.id();
    let origin = "https://github.com/o/r.git";
    git(&checkout.root(), &["remote", "add", "origin", origin]);
    let world = tempfile::tempdir().unwrap();
    let programs = world.path().join("programs");
    std::fs::create_dir(&programs).unwrap();
    let place = Place {
        dir: world.path().to_path_buf(),
        origin: checkout.root(),
        clock: Arc::new(lane::VirtualClock::new(now())),
    };
    let program = programs.join("gh");
    test_github::install(&program, &test_github::state_in(&place.dir), &place.origin).unwrap();
    let github = FakeGh::installed(place, program);
    let path = std::env::var("PATH").unwrap();
    let path = format!("{}:{path}", programs.display());
    let next = || {
        let mut command = checkout.improve(&["next", "--json"]);
        command.env("PATH", &path).env(lane::FRESH_ISSUES_ENV, "1");
        answers(command)
    };

    let number = github.issue_opened("Make it quick", &format!("{id} is slow"), &[]);
    let written_by = |login: &str| {
        let author = json!({"login": login, "__typename": "User"});
        let by = format!(r#""author":{author},"editor":null,"lastEditedAt":null"#);
        github.written(&format!("I_{number}"), &by);
    };
    written_by("keeper");
    let covered = next();
    assert_eq!(covered["issues_not_read"], Value::Null);
    assert_eq!(
        covered["passed_over"][0]["covered_by"],
        format!("the open issue \"Make it quick\" (#{number})")
    );
    assert_eq!(covered["suggestion"], Value::Null);

    github.has_account("stranger", "User");
    written_by("stranger");
    let after = next();
    assert_eq!(after["issues_not_read"], Value::Null);
    assert_eq!(after["suggestion"]["id"], json!(id));
}
