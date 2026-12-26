#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use pulls::{Behind, ChangeCheck, MergeTheBase, OwnChecks, behind};
use serde_json::{Value, json};
use wf::{AnswerPart, CheckRecord, Checkout, DefaultBranch, Gh, Starting, Timestamp, ToolFn};

const BRANCH_RULES: &str = "RulesOfTheBranch";
const PROTECTION: &str = "ProtectionOfTheBranch";
const OF_BRANCH: &str = "PullRequestsOfBranch";
const PROTECTED: &str = "protected";
const LOCKS: &[&str] = &["**/Cargo.lock"];
const NO_PROOF: &str = "no proof that the two changes fit together";

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
    lands_on: DefaultBranch,
}

fn at() -> Timestamp {
    "2026-01-02T05:00:00Z".parse().unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let ran = Command::new("git")
        .args(["-c", "user.name=ada", "-c", "user.email=ada@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{args:?} {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

fn commit(dir: &Path, file: &str, text: &str, message: &str) -> String {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

fn page(nodes: &[Value]) -> Value {
    json!({"totalCount": nodes.len(), "pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": nodes})
}

fn of_repository(repository: Value) -> Value {
    json!({"data": {"repository": repository}})
}

fn checks_rule(strict: bool, checks: &[&str]) -> Value {
    let checks: Vec<Value> = checks.iter().map(|name| json!({"context": name})).collect();
    json!({"type": "REQUIRED_STATUS_CHECKS", "parameters": {
        "__typename": "RequiredStatusChecksParameters",
        "strictRequiredStatusChecksPolicy": strict, "requiredStatusChecks": checks,
    }})
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let (origin, here) = (dir.path().join("origin"), dir.path().join("here"));
        std::fs::create_dir(&origin).unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        commit(&origin, "lamp/lamp.txt", "dark\n", "Start");
        commit(&origin, "Cargo.lock", "one\n", "Lock");
        git(&origin, &["branch", "release"]);
        git(dir.path(), &["clone", "-q", "origin", "here"]);
        let github = "https://github.com/o/r.git";
        git(&here, &["remote", "set-url", "--push", "origin", github]);
        git(&here, &["switch", "-q", "-c", "fix-lamp"]);
        commit(&here, "lamp/lamp.txt", "bright\n", "Make the lamp bright");
        let program = dir.path().join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncd '{}'\nasked={PROTECTED}\nfor query in {BRANCH_RULES} {PROTECTION} {OF_BRANCH}; do\n  case \"$*\" in *\"query $query(\"*) asked=$query;; esac\ndone\nif [ ! -f \"$asked\" ]; then echo \"no answer to $asked\" >&2; exit 1; fi\nexec cat \"$asked\"\n",
                dir.path().display()
            ),
        )
        .unwrap();
        let mut gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(at()))
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        let world = World {
            dir,
            gh,
            lands_on: DefaultBranch {
                remote: String::from("origin"),
                name: String::from("main"),
                ..DefaultBranch::default()
            },
        };
        world.rules(&Value::Null, &[]);
        world.answers(
            PROTECTED,
            &json!({"protected": false, "protection": {"enabled": false}}),
        );
        world.open_into(&[]);
        world
    }

    fn answers(&self, asked: &str, answer: &Value) {
        std::fs::write(self.dir.path().join(asked), answer.to_string()).unwrap();
    }

    fn rules(&self, protection: &Value, rules: &[Value]) {
        self.answers(
            BRANCH_RULES,
            &of_repository(json!({"ref": {"refUpdateRule": protection, "rules": page(rules)}})),
        );
    }

    fn classic_protection_with_a_check(&self, strict: Option<bool>) {
        let rule = json!({
            "requiredApprovingReviewCount": 0, "requiredStatusCheckContexts": ["build"],
            "requiresCodeOwnerReviews": false, "requiresConversationResolution": false,
            "requiresLinearHistory": false, "requiresSignatures": false,
        });
        self.rules(&rule, &[]);
        let shown = strict.map(|strict| json!({"requiresStrictStatusChecks": strict}));
        self.answers(
            PROTECTION,
            &of_repository(json!({"ref": {"branchProtectionRule": shown}})),
        );
    }

    fn rules_cannot_be_read(&self) {
        std::fs::remove_file(self.dir.path().join(BRANCH_RULES)).unwrap();
    }

    fn open_into(&self, bases: &[&str]) {
        let nodes: Vec<Value> = (7..)
            .zip(bases)
            .map(|(number, base)| {
                json!({"number": number, "baseRefName": base, "headRepository": {"nameWithOwner": "o/r"}})
            })
            .collect();
        self.answers(
            OF_BRANCH,
            &json!({"data": {"head": {"nameWithOwner": "o/r"}, "repository": {"pullRequests": page(&nodes)}}}),
        );
    }

    fn origin(&self) -> PathBuf {
        self.dir.path().join("origin")
    }

    fn here(&self) -> PathBuf {
        self.dir.path().join("here")
    }

    fn lands(&self, file: &str, text: &str, message: &str) -> String {
        commit(&self.origin(), file, text, message)
    }

    fn with<T>(&self, call: impl FnOnce(&Checkout<'_>) -> T) -> T {
        call(&Checkout {
            root: &self.here(),
            gh: &self.gh,
            state_dir: &self.dir.path().join("state"),
            default_branch: &self.lands_on,
            session: None,
            record: CheckRecord::none(),
            starting: &Starting::of(lane::Repo::new(self.here())),
        })
    }

    fn asked(&self, base: Option<&str>, everything: &[&str]) -> Result<Behind, String> {
        self.with(|checkout| behind(checkout, base, everything))
            .map_err(|error| format!("{error:#}"))
    }

    fn behind(&self) -> Behind {
        self.asked(None, LOCKS).unwrap()
    }

    fn touched(&self) -> Vec<String> {
        let touched = self.behind().touched;
        touched.into_iter().map(|touched| touched.path).collect()
    }
}

#[test]
fn five_commits_in_other_folders_need_not_be_merged_and_are_listed() {
    let world = World::new();
    let landed: Vec<String> = (1..=5)
        .map(|n| {
            world.lands(
                &format!("door/{n}.txt"),
                "shut\n",
                &format!("Shut door {n}"),
            )
        })
        .collect();
    let before = git(&world.here(), &["rev-parse", "HEAD"]);
    let behind = world.behind();
    let said = behind.human();
    assert_eq!(behind.merge_the_base, MergeTheBase::NeedNot, "{said}");
    assert!(said.starts_with("Need not merge the base"), "{said}");
    assert!(said.contains("5 commits not in this branch"), "{said}");
    for (n, commit) in (1..).zip(&landed) {
        let line = format!("- {} Shut door {n}", &commit[..9]);
        assert!(said.contains(&line), "{said}");
    }
    assert!(said.contains(NO_PROOF), "{said}");
    assert_eq!(git(&world.here(), &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&world.here(), &["status", "--porcelain"]), "");
}

#[test]
fn a_lock_file_the_factory_named_should_be_merged_and_one_it_did_not_name_is_said() {
    let world = World::new();
    let commit = world.lands("Cargo.lock", "two\n", "Update a crate");
    let behind = world.behind();
    let said = behind.human();
    assert_eq!(behind.merge_the_base, MergeTheBase::Should, "{said}");
    let line = format!(
        "- Cargo.lock: the factory named it as touching everything (by {})",
        &commit[..9]
    );
    assert!(said.contains(&line), "{said}");
    assert!(!said.contains(NO_PROOF), "{said}");

    let unnamed = world.asked(None, &[]).unwrap();
    let said = unnamed.human();
    assert_eq!(unnamed.merge_the_base, MergeTheBase::NeedNot, "{said}");
    assert!(
        said.contains("this factory named no paths as touching everything"),
        "{said}"
    );
    let refused = world.asked(None, &["a["]).unwrap_err();
    assert!(refused.contains("\"a[\""), "{refused}");
}

struct NamesItsLocks;

impl OwnChecks for NamesItsLocks {
    const CHECKS: &'static [ChangeCheck] = &[];
    const TOUCHES_EVERYTHING: &'static [&'static str] = LOCKS;
}

#[test]
fn the_tool_judges_by_the_paths_the_factory_registered() {
    let world = World::new();
    world.lands("Cargo.lock", "two\n", "Update a crate");
    let ToolFn::WithData(tool) = pulls::tool_with::<NamesItsLocks>().call else {
        panic!("the tool needs no unit");
    };
    let answer = world
        .with(|checkout| tool.call(checkout, &json!({"verb": "behind"})))
        .unwrap();
    let [AnswerPart::Own(said)] = answer.parts() else {
        panic!("behind gives its own words alone: {answer:?}");
    };
    assert!(said.starts_with("Should merge the base"), "{said}");
}

#[test]
fn a_file_both_sides_touch_should_be_merged_also_when_the_branch_moved_it() {
    let lines: String = (1..=20).map(|line| format!("line {line}\n")).collect();
    for moves in [false, true] {
        let world = World::new();
        world.lands("list.txt", &lines, "Add a list");
        git(
            &world.here(),
            &["pull", "-q", "--no-rebase", "--no-edit", "origin", "main"],
        );
        if moves {
            git(&world.here(), &["mv", "list.txt", "moved.txt"]);
            git(&world.here(), &["commit", "-q", "-m", "Move the list"]);
        } else {
            let ours = lines.replace("line 1\n", "ours\n");
            commit(&world.here(), "list.txt", &ours, "Edit the top");
        }
        let theirs = lines.replace("line 20\n", "theirs\n");
        world.lands("list.txt", &theirs, "Edit the end");
        let behind = world.behind();
        let said = behind.human();
        assert_eq!(behind.merge_the_base, MergeTheBase::Should, "{said}");
        assert!(
            said.contains("- list.txt: this change touches it too"),
            "{said}"
        );
    }
}

#[test]
fn a_conflict_must_be_merged_and_names_its_files_even_when_the_rules_are_not_read() {
    let world = World::new();
    world.lands("lamp/lamp.txt", "dim\n", "Dim the lamp");
    world.rules_cannot_be_read();
    let behind = world.behind();
    let said = behind.human();
    assert_eq!(behind.merge_the_base, MergeTheBase::Must, "{said}");
    assert_eq!(behind.conflicts, ["lamp/lamp.txt"]);
    assert!(
        said.contains("Files that conflict:\n- lamp/lamp.txt"),
        "{said}"
    );
    assert_eq!(git(&world.here(), &["status", "--porcelain"]), "");
}

#[test]
fn only_rules_that_want_the_branch_up_to_date_make_it_a_must() {
    let world = World::new();
    world.lands("door/1.txt", "shut\n", "Shut the door");
    for (strict, checks, expected) in [
        (true, &["build"][..], MergeTheBase::Must),
        (false, &["build"], MergeTheBase::NeedNot),
        (true, &[], MergeTheBase::NeedNot),
    ] {
        world.rules(&Value::Null, &[checks_rule(strict, checks)]);
        let said = world.behind().human();
        assert_eq!(world.behind().merge_the_base, expected, "{said}");
    }
    for (strict, expected) in [
        (Some(true), MergeTheBase::Must),
        (Some(false), MergeTheBase::NeedNot),
        (None, MergeTheBase::NotKnown),
    ] {
        world.classic_protection_with_a_check(strict);
        let said = world.behind().human();
        assert_eq!(world.behind().merge_the_base, expected, "{said}");
    }
}

#[test]
fn rules_that_could_not_be_read_are_said_in_place_of_need_not() {
    let world = World::new();
    world.lands("door/1.txt", "shut\n", "Shut the door");
    world.rules_cannot_be_read();
    let behind = world.behind();
    let said = behind.human();
    assert_eq!(behind.merge_the_base, MergeTheBase::NotKnown, "{said}");
    assert!(!said.to_lowercase().contains("need not"), "{said}");
    assert!(
        said.contains("could not be read (") && said.contains("Shut the door"),
        "{said}"
    );

    world.lands("Cargo.lock", "two\n", "Update a crate");
    let behind = world.behind();
    let said = behind.human();
    assert_eq!(behind.merge_the_base, MergeTheBase::Should, "{said}");
    assert!(said.contains("could not be read ("), "{said}");
}

#[test]
fn what_the_last_merge_of_the_base_brought_in_is_not_counted_again() {
    let world = World::new();
    world.lands("Cargo.lock", "two\n", "Update a crate");
    world.lands("door/1.txt", "shut\n", "Shut the door");
    assert_eq!(world.touched(), ["Cargo.lock"]);
    git(
        &world.here(),
        &["pull", "-q", "--no-rebase", "--no-edit", "origin", "main"],
    );

    world.rules_cannot_be_read();
    let behind = world.behind();
    let said = behind.human();
    assert_eq!(behind.merge_the_base, MergeTheBase::NeedNot, "{said}");
    assert!(said.contains("already holds all of origin/main"), "{said}");

    world.rules(&Value::Null, &[]);
    world.lands("door/1.txt", "open\n", "Open the door");
    let behind = world.behind();
    let said = behind.human();
    assert_eq!(behind.merge_the_base, MergeTheBase::NeedNot, "{said}");
    let subjects: Vec<&str> = behind
        .new_commits
        .iter()
        .map(|commit| commit.subject.as_str())
        .collect();
    assert_eq!(subjects, ["Open the door"]);
}

#[test]
fn it_compares_with_the_base_of_the_open_pull_request_unless_one_is_named() {
    let world = World::new();
    world.lands("Cargo.lock", "two\n", "Update a crate");
    world.open_into(&["release"]);
    let behind = world.behind();
    assert_eq!(behind.base, "origin/release");
    assert!(behind.new_commits.is_empty(), "{}", behind.human());
    let named = world.asked(Some("main"), LOCKS).unwrap();
    assert_eq!(named.base, "origin/main");
    assert_eq!(named.merge_the_base, MergeTheBase::Should);
}

#[test]
fn a_base_that_cannot_be_fetched_gets_no_answer_and_uncommitted_files_are_said() {
    let world = World::new();
    world.lands("door/1.txt", "shut\n", "Shut the door");
    std::fs::write(world.here().join("new.txt"), "new\n").unwrap();
    let said = world.behind().human();
    assert!(
        said.contains("only commits were compared, so 1 file"),
        "{said}"
    );
    std::fs::rename(world.origin(), world.dir.path().join("gone")).unwrap();
    let refused = world.asked(None, LOCKS).unwrap_err();
    assert!(refused.contains("the fetch failed"), "{refused}");
}
