use std::path::PathBuf;
use std::process::Command;

use jiff::{SignedDuration, Timestamp};

use test_services::MadeOnce;
use wf::report::shell::everything_ran_from;

use super::known::SwitchedByAnother;
use super::*;
use crate::git::made_once;

struct Repository {
    dir: tempfile::TempDir,
}

impl Repository {
    fn new(format: &str) -> Repository {
        static OF_FILES: MadeOnce = MadeOnce::new();
        static OF_REFTABLE: MadeOnce = MadeOnce::new();
        let once = match format {
            "files" => &OF_FILES,
            "reftable" => &OF_REFTABLE,
            other => panic!("no repository is kept for the ref format {other}"),
        };
        Repository {
            dir: made_once(once, || Repository::made(format).dir),
        }
    }

    fn made(format: &str) -> Repository {
        let repository = Repository {
            dir: tempfile::tempdir().unwrap(),
        };
        let format = format!("--ref-format={format}");
        repository.git(&["init", "-q", "-b", "main", &format]);
        repository.git(&["commit", "-q", "--allow-empty", "-m", "Start"]);
        repository.git(&["branch", "topic"]);
        repository
    }

    fn git(&self, args: &[&str]) {
        let mut command = Command::new("git");
        for variable in proof::POINTS_GIT_ELSEWHERE {
            command.env_remove(variable);
        }
        let output = command
            .args(["-c", "user.name=Ada", "-c", "user.email=a@example.com"])
            .args(["-c", "commit.gpgSign=false"])
            .args(args)
            .current_dir(self.dir.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    fn tree(&self) -> WorkTree {
        WorkTree::around(self.dir.path()).unwrap()
    }

    fn sights(&self, may_ask: MayAskGit) -> Sights {
        let tree = self.tree();
        let sight = Sight::of(&tree, may_ask).unwrap();
        [(tree.top, sight)].into()
    }
}

fn by(call: &str, subagent: Option<&str>) -> Caller {
    Caller {
        call: Some(call.to_owned()),
        subagent: subagent.map(str::to_owned),
    }
}

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

#[derive(Clone, Copy)]
enum Ran {
    NoGit,
    ASwitch,
}
use Ran::{ASwitch, NoGit};

fn nobody(_: &str, _: &str) -> bool {
    false
}

fn another_session(_: &str, _: &str) -> bool {
    true
}

struct Session<'a> {
    known: Known,
    repository: &'a Repository,
}

impl Session<'_> {
    fn may_switch(&self, ran: Ran) -> BTreeSet<String> {
        match ran {
            NoGit => BTreeSet::new(),
            ASwitch => [self.repository.tree().top].into(),
        }
    }

    fn begins(&mut self, by: Caller, runs: Ran) {
        let sights = self.repository.sights(MayAskGit::Yes);
        let begun = Begun {
            by,
            may_switch: self.may_switch(runs),
            told: BTreeSet::new(),
            is_refused: false,
        };
        self.known.begins(begun, &sights, now(), &nobody);
    }

    fn ends(&mut self, by: &Caller, ran: Ran) {
        self.ends_beside(by, ran, false, &nobody);
    }

    fn ends_beside(
        &mut self,
        by: &Caller,
        ran: Ran,
        still_runs: bool,
        switched_by_another: SwitchedByAnother<'_>,
    ) {
        let sights = self.repository.sights(MayAskGit::Yes);
        let ended = Ended {
            may_have_switched: self.may_switch(ran),
            still_runs,
        };
        self.known.ends(by, &sights, &ended, switched_by_another);
    }

    fn left_on_at(
        &self,
        by: &Caller,
        now: Timestamp,
        switched_by_another: SwitchedByAnother<'_>,
    ) -> Option<Head> {
        let sights = self.repository.sights(MayAskGit::Yes);
        let (top, sight) = sights.first_key_value().unwrap();
        self.known
            .left_on_before_a_switch_elsewhere(top, sight, (by, now), switched_by_another)
            .map(|place| place.head.clone())
    }

    fn left_on(&self, by: &Caller) -> Option<Head> {
        self.left_on_at(by, now(), &nobody)
    }
}

fn started(repository: &Repository) -> Session<'_> {
    let mut session = Session {
        known: Known::default(),
        repository,
    };
    session.begins(by("first", None), NoGit);
    session.ends(&by("first", None), NoGit);
    session
}

fn main_branch() -> Head {
    Head::Branch(String::from("main"))
}

#[test]
fn a_switch_elsewhere_stays_untold_through_calls_that_run_side_by_side() {
    for format in ["files", "reftable"] {
        let repository = Repository::new(format);
        let mut session = started(&repository);
        repository.git(&["switch", "-q", "topic"]);
        let (one, other) = (by("one", None), by("other", None));
        session.begins(one.clone(), NoGit);
        session.begins(other.clone(), NoGit);
        session.ends(&one, NoGit);
        session.ends(&other, NoGit);
        assert_eq!(
            session.left_on(&by("commit", None)),
            Some(main_branch()),
            "{format}"
        );
        repository.git(&["switch", "-q", "main"]);
        assert_eq!(session.left_on(&by("commit", None)), None, "{format}");
    }
}

#[test]
fn a_session_that_switches_to_the_branch_someone_already_chose_has_chosen_it_too() {
    for format in ["files", "reftable"] {
        let repository = Repository::new(format);
        let mut session = started(&repository);
        repository.git(&["switch", "-q", "topic"]);
        let switch = by("switch", None);
        session.begins(switch.clone(), NoGit);
        repository.git(&["switch", "-q", "topic"]);
        session.ends(&switch, ASwitch);
        assert_eq!(session.left_on(&by("commit", None)), None, "{format}");
    }
}

#[test]
fn a_switch_while_a_subagent_or_a_background_git_command_runs_may_be_the_sessions_own() {
    let repository = Repository::new("files");
    let mut session = started(&repository);
    session.begins(by("script", Some("helper")), NoGit);
    repository.git(&["switch", "-q", "topic"]);
    let commit = by("commit", None);
    assert_eq!(session.left_on(&commit), None);
    let later = now() + SignedDuration::from_hours(2);
    assert_eq!(
        session.left_on_at(&commit, later, &nobody),
        Some(main_branch())
    );

    let repository = Repository::new("files");
    let mut session = started(&repository);
    let background = by("background", None);
    session.begins(background.clone(), NoGit);
    session.ends_beside(&background, NoGit, true, &nobody);
    repository.git(&["switch", "-q", "topic"]);
    assert_eq!(session.left_on(&commit), None);
}

#[test]
fn a_running_call_that_names_no_switch_yields_to_another_sessions_git_command() {
    let repository = Repository::new("files");
    for (runs, wanted) in [(NoGit, Some(main_branch())), (ASwitch, None)] {
        repository.git(&["switch", "-q", "main"]);
        let mut session = started(&repository);
        session.begins(by("long", Some("helper")), runs);
        repository.git(&["switch", "-q", "topic"]);
        let commit = by("commit", None);
        assert_eq!(session.left_on_at(&commit, now(), &another_session), wanted);
    }
}

#[test]
fn a_call_a_later_one_of_the_same_caller_follows_is_no_longer_taken_to_run() {
    let repository = Repository::new("files");
    let mut session = started(&repository);
    session.begins(by("declined", Some("helper")), NoGit);
    let next = by("next", Some("helper"));
    session.begins(next.clone(), NoGit);
    session.ends(&next, NoGit);
    repository.git(&["switch", "-q", "topic"]);
    assert_eq!(session.left_on(&by("commit", None)), Some(main_branch()));
}

#[test]
fn only_a_command_that_can_move_the_head_of_a_tree_may_switch_it() {
    let repository = Repository::new("files");
    let top = repository.tree().top;
    for (command, wanted) in [
        ("git switch topic", true),
        ("git checkout topic", true),
        ("git rebase main", true),
        ("git bisect start", true),
        ("git stash branch topic", true),
        ("git branch -m other", true),
        ("git pull --rebase", true),
        ("git my-own-alias", true),
        ("git --git-dir=.git switch topic", true),
        ("git add . && cargo test", false),
        ("git -c a.b=c log", false),
        ("git commit -m x && git push", false),
        ("git fetch", false),
        ("git pull", false),
        ("git stash", false),
        ("git branch other", false),
        ("git checkout -- a.rs", false),
        ("cargo test", false),
    ] {
        let ran = everything_ran_from(command, repository.dir.path());
        assert_eq!(may_switch(&ran, &top), wanted, "{command}");
        assert!(
            !may_switch(&ran, "/elsewhere") || command.contains("--git-dir"),
            "{command}"
        );
    }
}

#[test]
fn a_switch_during_a_call_is_elsewhere_only_when_another_sessions_git_command_made_it() {
    let repository = Repository::new("files");
    for (switched_by_another, ran, wanted) in [
        (true, NoGit, Some(main_branch())),
        (true, ASwitch, None),
        (false, NoGit, None),
    ] {
        repository.git(&["switch", "-q", "main"]);
        let mut session = started(&repository);
        let long = by("long", None);
        session.begins(long.clone(), NoGit);
        repository.git(&["switch", "-q", "topic"]);
        session.ends_beside(&long, ran, false, &|_, _| switched_by_another);
        assert_eq!(session.left_on(&by("commit", None)), wanted);
    }
}

#[test]
fn a_branch_kept_in_reftables_is_not_read_for_a_call_that_runs_no_git() {
    let repository = Repository::new("reftable");
    let place = |may_ask| {
        let sights = repository.sights(may_ask);
        sights.into_values().next().unwrap().place
    };
    assert_eq!(place(MayAskGit::No), None);
    assert_eq!(place(MayAskGit::Yes).unwrap().head, main_branch());
}

#[test]
fn a_call_acts_on_the_tree_its_git_command_names() {
    let repository = Repository::new("files");
    let top = repository.tree().top;
    let elsewhere = PathBuf::from("/");
    for command in [
        format!("cd {top} && git commit -m x"),
        format!("git -c a.b=c -C {top} commit -m x"),
        format!("git -C ~{}{top} commit -m x", "/..".repeat(20)),
    ] {
        let ran = everything_ran_from(&command, &elsewhere);
        let tops: Vec<String> = acting(&ran).into_iter().map(|call| call.tree.top).collect();
        assert_eq!(tops, [top.as_str()], "{command}");
    }
    let named = format!("git --git-dir={top}/.git commit -m x");
    let ran = everything_ran_from(&named, repository.dir.path());
    assert!(acting(&ran).is_empty());
}
