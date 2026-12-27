#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "../../lane/tests/support/signing.rs"]
mod signing;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::Command;

use pulls::{MergeMethod, Merging, Which, merge_here};
use serde_json::{Value, json};
use wf::{
    AnswerPart, CheckRecord, Checkout, DefaultBranch, Gh, Starting, Timestamp, ToolFn, TreeChecked,
    TreeToCheck, TreeVerdict, VerifiedHere,
};

const BY_SESSIONS: Merging = Merging::BySessions {
    which: Which::WithNothingInTheWay,
    if_several_methods: MergeMethod::Squash,
};
const LAMP: &str = "lamp.txt";
const LIST: &str = "list.txt";
const BRANCH: &str = "fix-lamp";

fn at() -> Timestamp {
    "2026-01-02T05:00:00Z".parse().unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let ran = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{args:?} {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim_end().to_owned()
}

fn commit(dir: &Path, file: &str, text: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "-f", file]);
    git(dir, &["commit", "-q", "-m", &format!("Change {file}")]);
}

fn passed() -> TreeChecked {
    TreeChecked {
        verdict: TreeVerdict::Passed {
            checks: vec![String::from("lit")],
        },
        notes: Vec::new(),
    }
}

fn still_runs() -> TreeChecked {
    TreeChecked {
        verdict: TreeVerdict::StillRunning {
            what: String::from("the check lit still runs, as job 4"),
        },
        notes: Vec::new(),
    }
}

fn passes(_: &TreeToCheck<'_>) -> TreeChecked {
    passed()
}

type Checks<'a> = &'a dyn Fn(&TreeToCheck<'_>) -> TreeChecked;

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
    merging: Merging,
    commits: lane::Commits,
    a_check_runs: Cell<bool>,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\necho \"$*\" >> '{}/calls'\nexit 1\n",
                dir.path().display()
            ),
        )
        .unwrap();
        let gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(at()))
        };
        let world = World {
            dir,
            gh,
            merging: BY_SESSIONS,
            commits: lane::Commits::Wf,
            a_check_runs: Cell::new(false),
        };
        std::fs::create_dir(world.main()).unwrap();
        let main = world.main();
        git(&main, &["init", "-q", "-b", "main"]);
        git(&main, &["config", "user.name", "ada"]);
        git(&main, &["config", "user.email", "ada@example.com"]);
        commit(&main, LAMP, "dark\n");
        commit(&main, LIST, "one\n");
        let here = world.here();
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                BRANCH,
                here.to_str().unwrap(),
            ],
        );
        world
    }

    fn with_a_change() -> World {
        let world = World::new();
        commit(&world.here(), LAMP, "lit\n");
        world.opens();
        world
    }

    fn main(&self) -> PathBuf {
        self.dir.path().join("main")
    }

    fn here(&self) -> PathBuf {
        self.dir.path().join("here")
    }

    fn base(&self) -> String {
        git(&self.main(), &["rev-parse", "refs/heads/main"])
    }

    fn on_the_checkout<T>(&self, checks: Checks<'_>, asks: impl FnOnce(&Checkout<'_>) -> T) -> T {
        let here = self.here();
        let starting = Starting::of(lane::Repo::new(&here));
        let default_branch = DefaultBranch {
            remote: String::from("origin"),
            name: String::from("main"),
            commits: self.commits.clone(),
            ..DefaultBranch::default()
        };
        let verified = || {
            Ok(VerifiedHere {
                headline: String::from("lit passed"),
                tree: git(&here, &["rev-parse", "HEAD^{tree}"]),
                for_a_pull_request: String::from("- `lit`: passed"),
            })
        };
        let checks = |asked: &TreeToCheck<'_>| {
            if !self.a_check_runs.get() || git(asked.tree, &["rev-parse", "HEAD"]) != asked.commit {
                (asked.puts_the_commit_there)().map_err(|error| format!("{error:#}"))?;
            }
            let checked = checks(asked);
            let runs = matches!(checked.verdict, TreeVerdict::StillRunning { .. });
            self.a_check_runs.set(runs);
            Ok(checked)
        };
        let answer = asks(&Checkout {
            root: &here,
            gh: &self.gh,
            state_dir: &self.dir.path().join("state"),
            session: None,
            starting: &starting,
            record: CheckRecord::answered_by(&verified).added_to_by(&checks),
            default_branch: &default_branch,
        });
        let calls = std::fs::read_to_string(self.dir.path().join("calls"));
        assert!(calls.is_err(), "gh was started: {calls:?}");
        answer
    }

    fn call(&self, arguments: &Value) -> Result<String, String> {
        let ToolFn::WithData(tool) = pulls::tool().call else {
            panic!("the tool needs no unit");
        };
        let answer = self.on_the_checkout(&passes, |checkout| tool.call(checkout, arguments));
        answer.map(|answer| match answer.parts() {
            [AnswerPart::Own(said)] => said.clone(),
            parts => panic!("{parts:?}"),
        })
    }

    fn open(&self, more: Value) -> Result<String, String> {
        let mut arguments = json!({"verb": "open", "title": "Light the lamp", "sections": [
            {"heading": "What changed", "text": "The lamp is lit"},
            {"heading": "Why", "text": "It was dark"},
            {"heading": "How to try it", "text": "Look at it"},
        ]});
        for (name, value) in more.as_object().unwrap() {
            arguments[name] = value.clone();
        }
        self.call(&arguments)
    }

    fn opens(&self) -> String {
        self.open(json!({})).unwrap()
    }

    fn merge(&self, checks: Checks<'_>) -> Result<String, String> {
        self.on_the_checkout(checks, |checkout| merge_here(checkout, self.merging))
            .map(|ended| ended.human())
            .map_err(|error| format!("{error:#}"))
    }

    fn says(&self, verb: &str) -> String {
        self.call(&json!({"verb": verb})).unwrap()
    }

    fn trees(&self) -> usize {
        git(&self.main(), &["worktree", "list"]).lines().count()
    }
}

#[test]
fn the_checks_see_the_merged_files_and_a_failure_leaves_the_base_as_it_was() {
    let world = World::with_a_change();
    commit(&world.main(), LIST, "one\ntwo\n");
    let base = world.base();
    let seen = RefCell::new(Vec::new());
    let both = |asked: &TreeToCheck<'_>| {
        let read = |file| std::fs::read_to_string(asked.tree.join(file)).unwrap();
        seen.borrow_mut().push((read(LAMP), read(LIST)));
        TreeChecked {
            verdict: TreeVerdict::NotPassed {
                why: String::from("lit failed: too bright for two"),
            },
            notes: Vec::new(),
        }
    };
    let refused = world.merge(&both).unwrap_err();
    assert_eq!(
        *seen.borrow(),
        [(String::from("lit\n"), String::from("one\ntwo\n"))]
    );
    assert!(refused.contains("main is as it was"), "{refused}");
    assert!(refused.contains("too bright for two"), "{refused}");
    assert_eq!(world.base(), base);
    assert_eq!(git(&world.main(), &["status", "--porcelain"]), "");
}

#[test]
fn a_base_that_moves_during_the_checks_is_merged_and_checked_anew() {
    let world = World::with_a_change();
    let rounds = Cell::new(0);
    let seen = RefCell::new(Vec::new());
    let moves_once = |asked: &TreeToCheck<'_>| {
        rounds.set(rounds.get() + 1);
        seen.borrow_mut()
            .push(std::fs::read_to_string(asked.tree.join(LIST)).unwrap());
        if rounds.get() == 1 {
            commit(&world.main(), LIST, "one\nmoved\n");
        }
        passed()
    };
    let said = world.merge(&moves_once).unwrap();
    assert_eq!(*seen.borrow(), ["one\n", "one\nmoved\n"]);
    assert!(said.contains("is merged"), "{said}");
    let read = |file| std::fs::read_to_string(world.main().join(file)).unwrap();
    assert_eq!(
        (read(LAMP), read(LIST)),
        ("lit\n".into(), "one\nmoved\n".into())
    );

    let world = World::with_a_change();
    let always = |_: &TreeToCheck<'_>| {
        rounds.set(rounds.get() + 1);
        commit(&world.main(), LIST, &format!("{}\n", rounds.get()));
        passed()
    };
    let refused = world.merge(&always).unwrap_err();
    assert!(refused.contains("times in a row"), "{refused}");
    let main = std::fs::read_to_string(world.main().join(LAMP)).unwrap();
    assert_eq!(main, "dark\n");
}

#[test]
fn the_checkout_of_the_base_gets_the_merge_and_keeps_its_own_changes() {
    let world = World::with_a_change();
    std::fs::write(world.main().join(LIST), "mine\n").unwrap();
    std::fs::write(world.main().join("new.txt"), "mine too\n").unwrap();
    world.merge(&passes).unwrap();
    let read = |file| std::fs::read_to_string(world.main().join(file)).unwrap();
    assert_eq!(read(LAMP), "lit\n");
    assert_eq!(read(LIST), "mine\n");
    assert_eq!(read("new.txt"), "mine too\n");
    assert_eq!(world.trees(), 2);
}

#[test]
fn a_merge_that_would_overwrite_changes_of_the_bases_checkout_is_refused_and_names_them() {
    let added = "added.txt";
    for (file, is_ignored) in [(LAMP, false), (added, false), (added, true)] {
        for appears_during_the_checks in [false, true] {
            let world = World::with_a_change();
            commit(&world.here(), added, "added\n");
            world.opens();
            if is_ignored {
                std::fs::write(world.main().join(".git/info/exclude"), added).unwrap();
            }
            let base = world.base();
            let writes = || std::fs::write(world.main().join(file), "mine\n").unwrap();
            let checked = Cell::new(false);
            if !appears_during_the_checks {
                writes();
            }
            let checks = |_: &TreeToCheck<'_>| {
                checked.set(true);
                if appears_during_the_checks {
                    writes();
                }
                passed()
            };
            let refused = world.merge(&checks).unwrap_err();
            let case = format!("{file} {is_ignored} {appears_during_the_checks}: {refused}");
            assert!(refused.contains("main is as it was"), "{case}");
            assert!(refused.contains(&format!("kept: {file}")), "{case}");
            assert_eq!(checked.get(), appears_during_the_checks, "{case}");
            assert_eq!(world.base(), base, "{case}");
            let kept = std::fs::read_to_string(world.main().join(file)).unwrap();
            assert_eq!(kept, "mine\n", "{case}");
            if !appears_during_the_checks {
                let shown = world.says("show");
                assert!(
                    shown.contains("has changes of its own") && shown.contains(file),
                    "{shown}"
                );
            }
        }
    }
}

#[test]
fn a_base_that_is_checked_out_nowhere_moves_too_and_a_second_merge_says_the_same_commit() {
    let world = World::with_a_change();
    git(&world.main(), &["switch", "-q", "-c", "other"]);
    let said = world.merge(&passes).unwrap();
    let tip = world.base();
    assert!(said.contains(&format!("{tip} is on main")), "{said}");
    let dark = std::fs::read_to_string(world.main().join(LAMP)).unwrap();
    assert_eq!(dark, "dark\n");
    git(&world.main(), &["switch", "-q", "main"]);
    commit(&world.main(), LIST, "later\n");
    let never = |_: &TreeToCheck<'_>| panic!("nothing is left to check");
    let again = world.merge(&never).unwrap();
    assert!(
        again.contains(&format!("merged already: {tip} is on main")),
        "{again}"
    );
    assert!(world.says("show").contains("already holds its commit"));
}

#[test]
fn while_a_check_runs_nothing_is_merged_and_the_next_call_checks_the_same_commit() {
    let world = World::with_a_change();
    let base = world.base();
    let commits = RefCell::new(Vec::new());
    let runs = |asked: &TreeToCheck<'_>| {
        commits
            .borrow_mut()
            .push(git(asked.tree, &["rev-parse", "HEAD"]));
        still_runs()
    };
    let said = world.merge(&runs).unwrap();
    assert!(said.contains("not merged into main yet"), "{said}");
    assert!(said.contains("job 4"), "{said}");
    world.merge(&runs).unwrap();
    assert_eq!(world.base(), base);
    world.merge(&passes).unwrap();
    let commits = commits.into_inner();
    assert_eq!(commits, [world.base(), world.base()]);
}

#[test]
fn the_next_call_keeps_the_signed_operator_merge_a_running_check_started_on() {
    let mut world = World::with_a_change();
    world.commits = signing::configured(&world.main());
    let base = world.base();
    let seen = RefCell::new(Vec::new());
    let check = |asked: &TreeToCheck<'_>| {
        assert_eq!(git(asked.tree, &["rev-parse", "HEAD"]), asked.commit);
        let mut seen = seen.borrow_mut();
        seen.push(asked.commit.to_owned());
        if seen.len() == 1 {
            still_runs()
        } else {
            passed()
        }
    };
    let said = world.merge(&check).unwrap();
    assert!(said.contains("job 4"), "{said}");
    assert_eq!(world.base(), base);
    let key = git(&world.main(), &["config", "user.signingkey"]);
    std::fs::remove_file(key).unwrap();
    world
        .merge(&check)
        .expect("resume the check without signing a fresh commit");
    assert_eq!(seen.into_inner(), [world.base(), world.base()]);
    signing::verified(&world.main(), "main", "configured");
}

#[test]
fn a_change_of_operator_or_signing_requires_a_new_merge_to_check() {
    let mut world = World::with_a_change();
    signing::configured(&world.main());
    world.commits = lane::Commits::Operator {
        model: "configured".into(),
        sign_off: false,
    };
    let config = |key, value| git(&world.main(), &["config", key, value]);
    config("commit.gpgsign", "false");
    config("user.name", "First");
    let seen = RefCell::new(Vec::new());
    let checking = |asked: &TreeToCheck<'_>| {
        let mut seen = seen.borrow_mut();
        assert!(
            !seen.iter().any(|id| id == asked.commit),
            "check the merge under the new settings"
        );
        seen.push(asked.commit.to_owned());
        still_runs()
    };
    world.merge(&checking).unwrap();
    config("user.name", "Operator");
    world.merge(&checking).unwrap();
    config("commit.gpgsign", "true");
    world.merge(&checking).unwrap();
    let signed = seen.borrow().last().unwrap().clone();
    git(&world.main(), &["verify-commit", &signed]);
    config("user.signingkey", "missing-new-key");
    let refused = world.merge(&passes).unwrap_err();
    assert!(refused.contains("commit-tree -S"), "{refused}");
}

#[test]
fn files_a_check_changed_between_two_calls_stay_changed_so_its_pass_merges_nothing() {
    for commits in [
        lane::Commits::Wf,
        lane::Commits::Operator {
            model: "chosen".into(),
            sign_off: false,
        },
    ] {
        let mut world = World::with_a_change();
        world.commits = commits;
        changed_files_prevent_merging(&world);
    }
}

fn changed_files_prevent_merging(world: &World) {
    let base = world.base();
    let formats = |asked: &TreeToCheck<'_>| {
        std::fs::write(asked.tree.join(LAMP), "lit by the check\n").unwrap();
        std::fs::write(asked.tree.join("running.txt"), "kept while it runs\n").unwrap();
        still_runs()
    };
    world.merge(&formats).unwrap();
    let ends = |asked: &TreeToCheck<'_>| {
        let read = |file| std::fs::read_to_string(asked.tree.join(file)).unwrap();
        assert_eq!(read(LAMP), "lit by the check\n");
        assert_eq!(read("running.txt"), "kept while it runs\n");
        std::fs::remove_file(asked.tree.join("running.txt")).unwrap();
        passed()
    };
    let refused = world.merge(&ends).unwrap_err();
    assert!(refused.contains("a check changed files"), "{refused}");
    assert!(refused.ends_with(LAMP), "{refused}");
    assert_eq!(world.base(), base);
    world.merge(&passes).unwrap();
    assert_eq!(git(&world.main(), &["show", "main:lamp.txt"]), "lit");
}

#[test]
fn show_and_merge_agree_that_files_not_committed_are_left_out_and_keep_nothing_from_merging() {
    let world = World::with_a_change();
    std::fs::write(world.here().join(LIST), "not committed\n").unwrap();
    std::fs::write(world.here().join("new.txt"), "not committed\n").unwrap();
    let shown = world.says("show");
    assert!(
        shown.contains("nothing found keeps it from merging into main"),
        "{shown}"
    );
    assert!(
        shown.contains("leaves them out: list.txt, new.txt"),
        "{shown}"
    );
    let said = world.merge(&passes).unwrap();
    assert!(said.contains("is merged"), "{said}");
    assert!(said.contains("not in it: list.txt, new.txt"), "{said}");
    assert_eq!(git(&world.main(), &["show", "main:list.txt"]), "one");
}

#[test]
fn a_file_deleted_in_the_bases_checkout_during_the_checks_stays_deleted() {
    let world = World::with_a_change();
    let base = world.base();
    let lamp = world.main().join(LAMP);
    let deletes = |_: &TreeToCheck<'_>| {
        std::fs::remove_file(&lamp).unwrap();
        passed()
    };
    let refused = world.merge(&deletes).unwrap_err();
    assert!(refused.contains("main is as it was"), "{refused}");
    assert!(refused.contains(&format!("kept: {LAMP}")), "{refused}");
    assert!(!lamp.exists());
    assert_eq!(world.base(), base);
}

#[test]
fn where_the_person_merges_they_get_a_command_that_moves_the_base_to_the_checked_files() {
    for is_checked_out in [true, false] {
        let mut world = World::with_a_change();
        world.merging = Merging::ByThePerson;
        if !is_checked_out {
            git(&world.main(), &["switch", "-q", "-c", "other"]);
        }
        let base = world.base();
        let refused = world.merge(&passes).unwrap_err();
        assert!(refused.contains("the person merges"), "{refused}");
        assert_eq!(world.base(), base);
        let command = refused.lines().last().unwrap();
        let ran = Command::new("sh").args(["-c", command]).output().unwrap();
        assert!(ran.status.success(), "{command} {ran:?}");
        assert_eq!(git(&world.main(), &["show", "main:lamp.txt"]), "lit");
        let said = world.merge(&passes).unwrap();
        assert!(said.contains("merged already"), "{said}");
        assert_eq!(world.trees(), 2);
    }
}

#[test]
fn a_conflict_is_listed_and_bringing_the_base_in_settles_it() {
    let world = World::with_a_change();
    commit(&world.main(), LAMP, "blue\n");
    let shown = world.says("show");
    assert!(shown.contains("conflicts with main in lamp.txt"), "{shown}");
    let refused = world.merge(&passes).unwrap_err();
    assert!(
        refused.contains("conflicts with main in lamp.txt"),
        "{refused}"
    );
    let left = world.says("base");
    assert!(left.contains("Merging main"), "{left}");
    std::fs::write(world.here().join(LAMP), "lit blue\n").unwrap();
    let finished = world.says("base");
    assert!(finished.contains("Merged main"), "{finished}");
    let refused = world.merge(&passes).unwrap_err();
    assert!(refused.contains("call open again"), "{refused}");
    world.opens();
    world.merge(&passes).unwrap();
    assert_eq!(git(&world.main(), &["show", "main:lamp.txt"]), "lit blue");
}

#[test]
fn open_fills_the_template_of_the_base_and_keeps_what_a_person_wrote() {
    let world = World::new();
    commit(
        &world.main(),
        "pull_request_template.md",
        "## Lamp\n\nWhich one\n",
    );
    commit(&world.main(), "CONTRIBUTING.md", "# Lamps\n");
    commit(&world.here(), LAMP, "lit\n");
    let rules = world.says("rules");
    assert!(
        rules.contains("pull_request_template.md") && rules.contains("CONTRIBUTING.md"),
        "{rules}"
    );
    let refused = world.open(json!({})).unwrap_err();
    assert!(refused.contains("\"Lamp\""), "{refused}");
    let lamp = |text: &str| json!({"sections": [{"heading": "Lamp", "text": text}]});
    let said = world.open(lamp("The one on the desk")).unwrap();
    assert!(
        said.starts_with("Wrote the description of fix-lamp"),
        "{said}"
    );
    let file = said.lines().next().unwrap().rsplit(": ").next().unwrap();
    let text = std::fs::read_to_string(file).unwrap();
    for part in ["The one on the desk", "- `lit`: passed"] {
        assert!(text.contains(part), "{text}");
    }
    std::fs::write(file, format!("A person's word\n\n{text}")).unwrap();
    let said = world.open(lamp("The one in the hall")).unwrap();
    assert!(said.starts_with("Updated"), "{said}");
    let text = std::fs::read_to_string(file).unwrap();
    assert!(
        text.contains("A person's word") && text.contains("in the hall"),
        "{text}"
    );
    world.merge(&passes).unwrap();

    commit(&world.here(), LAMP, "bright\n");
    let said = world.open(lamp("The one outside")).unwrap();
    assert!(said.starts_with("Wrote"), "{said}");
    let text = std::fs::read_to_string(file).unwrap();
    assert!(!text.contains("A person's word"), "{text}");
}

#[test]
fn open_without_texts_renews_the_checked_part_alone_and_show_says_the_change_moved_on() {
    let world = World::new();
    commit(&world.here(), LAMP, "lit\n");
    let refused = world.call(&json!({"verb": "open"})).unwrap_err();
    assert!(refused.contains("give a title and sections"), "{refused}");
    let said = world.opens();
    let file = said.lines().next().unwrap().rsplit(": ").next().unwrap();
    let written = std::fs::read_to_string(file).unwrap();
    assert!(!world.says("show").contains("was written for commit"));

    commit(&world.here(), LIST, "one\ntwo\n");
    let head = git(&world.here(), &["rev-parse", "HEAD"]);
    let said = world.says("open");
    assert!(said.contains("Only that part was renewed"), "{said}");
    let renewed = std::fs::read_to_string(file).unwrap();
    assert!(renewed.contains(&format!("At commit {head}:")), "{renewed}");
    let above = |text: &str| text.split(pulls::CHECKED_STARTS).next().unwrap().to_owned();
    assert_eq!(above(&renewed), above(&written));
    let shown = world.says("show");
    assert!(
        shown.contains("- new to it since then: list.txt"),
        "{shown}"
    );
    assert!(shown.contains("nothing found keeps it"), "{shown}");
    let said = world.merge(&passes).unwrap();
    assert!(said.contains("is merged"), "{said}");
}

#[test]
fn what_is_not_there_to_open_or_merge_is_refused_with_the_next_step() {
    let world = World::new();
    let refused = world.open(json!({})).unwrap_err();
    assert!(refused.contains("no commit that main lacks"), "{refused}");
    commit(&world.here(), LAMP, "lit\n");
    let refused = world.merge(&passes).unwrap_err();
    assert!(refused.contains("call open first"), "{refused}");
    let shown = world.says("show");
    assert!(shown.contains("no description yet: call open"), "{shown}");
    let refused = world.open(json!({"base": "gone"})).unwrap_err();
    assert!(refused.contains("no branch gone"), "{refused}");
    git(&world.here(), &["switch", "-q", "--detach"]);
    let refused = world.open(json!({})).unwrap_err();
    assert!(refused.contains("git switch -c"), "{refused}");
}

#[test]
fn change_compares_with_the_base_of_this_clone() {
    let world = World::with_a_change();
    let said = world.says("change");
    assert!(
        said.contains("this branch adds 1 commit and 1 file to main"),
        "{said}"
    );
    commit(
        &world.here(),
        LIST,
        "<<<<<<< ours\none\n=======\ntwo\n>>>>>>> theirs\n",
    );
    let said = world.says("change");
    assert!(
        said.contains(LIST) && said.contains("may not belong"),
        "{said}"
    );
}

#[test]
fn a_verb_that_needs_a_host_says_so_and_what_to_use_instead() {
    let world = World::with_a_change();
    for (arguments, instead) in [
        (json!({"verb": "remarks"}), "ask the person"),
        (
            json!({"verb": "answer", "remark": "a", "answered": "Yes"}),
            "answer the person",
        ),
        (json!({"verb": "issue", "issue": 7}), "start and a title"),
        (json!({"verb": "start", "issue": 7}), "give a title"),
        (json!({"verb": "show", "number": 7}), "leave the number out"),
    ] {
        let refused = world.call(&arguments).unwrap_err();
        assert!(refused.contains("no remote"), "{arguments}: {refused}");
        assert!(refused.contains(instead), "{arguments}: {refused}");
    }
    let refused = world.open(json!({"closes": 7})).unwrap_err();
    assert!(refused.contains("leave it out"), "{refused}");
}

#[test]
fn start_begins_at_the_base_of_this_clone_and_goes_on_when_asked_again() {
    let world = World::new();
    let start = json!({"verb": "start", "title": "Hang a second lamp"});
    let said = world.call(&start).unwrap();
    assert!(said.contains("only in this clone"), "{said}");
    let branch = git(&world.here(), &["symbolic-ref", "--short", "HEAD"]);
    assert_ne!(branch, BRANCH);
    assert_eq!(git(&world.here(), &["rev-parse", "HEAD"]), world.base());
    commit(&world.here(), "second.txt", "lamp\n");
    let head = git(&world.here(), &["rev-parse", "HEAD"]);
    let again = world.call(&start).unwrap();
    assert!(again.contains("before: go on with the branch"), "{again}");
    git(&world.here(), &["switch", "-q", BRANCH]);
    world.call(&start).unwrap();
    assert_eq!(git(&world.here(), &["rev-parse", "HEAD"]), head);
}

#[test]
fn a_pass_on_files_a_check_changed_merges_nothing_and_the_next_call_starts_clean() {
    let world = World::with_a_change();
    let base = world.base();
    let changes = |asked: &TreeToCheck<'_>| {
        std::fs::write(asked.tree.join(LAMP), "lit by the check\n").unwrap();
        passed()
    };
    let refused = world.merge(&changes).unwrap_err();
    assert!(refused.contains("a check changed files"), "{refused}");
    assert!(refused.ends_with(LAMP), "{refused}");
    assert_eq!(world.base(), base);
    world.merge(&passes).unwrap();
    assert_eq!(git(&world.main(), &["show", "main:lamp.txt"]), "lit");
}
