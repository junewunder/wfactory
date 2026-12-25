use std::path::PathBuf;
use std::process::Command;

use jiff::{SignedDuration, Timestamp};

use super::*;

struct Repository {
    dir: tempfile::TempDir,
}

impl Repository {
    fn new(format: &str) -> Repository {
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

const RAN_NO_GIT: Ended = Ended {
    may_have_switched: false,
    still_runs: false,
};
const RAN_GIT: Ended = Ended {
    may_have_switched: true,
    still_runs: false,
};

struct Session<'a> {
    known: Known,
    repository: &'a Repository,
}

impl Session<'_> {
    fn begins(&mut self, by: Caller) {
        let sights = self.repository.sights(MayAskGit::Yes);
        self.known.begins(by, &sights, &[], now());
    }

    fn ends(&mut self, by: &Caller, ended: Ended) {
        let sights = self.repository.sights(MayAskGit::Yes);
        self.known.ends(by, &sights, ended, |_, _| false);
    }

    fn left_on_at(&self, by: &Caller, now: Timestamp) -> Option<Head> {
        let sights = self.repository.sights(MayAskGit::Yes);
        let (top, sight) = sights.first_key_value().unwrap();
        self.known
            .left_on_before_a_switch_elsewhere(top, sight, by, now)
            .map(|place| place.head.clone())
    }

    fn left_on(&self, by: &Caller) -> Option<Head> {
        self.left_on_at(by, now())
    }
}

fn started(repository: &Repository) -> Session<'_> {
    let mut session = Session {
        known: Known::default(),
        repository,
    };
    session.begins(by("first", None));
    session.ends(&by("first", None), RAN_NO_GIT);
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
        session.begins(one.clone());
        session.begins(other.clone());
        session.ends(&one, RAN_NO_GIT);
        session.ends(&other, RAN_NO_GIT);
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
        session.begins(switch.clone());
        repository.git(&["switch", "-q", "topic"]);
        session.ends(&switch, RAN_GIT);
        assert_eq!(session.left_on(&by("commit", None)), None, "{format}");
    }
}

#[test]
fn a_switch_while_a_subagent_or_a_background_git_command_runs_may_be_the_sessions_own() {
    let repository = Repository::new("files");
    let mut session = started(&repository);
    session.begins(by("script", Some("helper")));
    repository.git(&["switch", "-q", "topic"]);
    let commit = by("commit", None);
    assert_eq!(session.left_on(&commit), None);
    let later = now() + SignedDuration::from_hours(2);
    assert_eq!(session.left_on_at(&commit, later), Some(main_branch()));

    let repository = Repository::new("files");
    let mut session = started(&repository);
    let background = by("background", None);
    session.begins(background.clone());
    let still_runs = Ended {
        still_runs: true,
        ..RAN_GIT
    };
    session.ends(&background, still_runs);
    repository.git(&["switch", "-q", "topic"]);
    assert_eq!(session.left_on(&commit), None);
}

#[test]
fn a_switch_during_a_call_is_elsewhere_only_when_another_sessions_git_command_made_it() {
    let repository = Repository::new("files");
    for (switched_by_another, ended, wanted) in [
        (true, RAN_NO_GIT, Some(main_branch())),
        (true, RAN_GIT, None),
        (false, RAN_NO_GIT, None),
    ] {
        repository.git(&["switch", "-q", "main"]);
        let mut session = started(&repository);
        let long = by("long", None);
        session.begins(long.clone());
        repository.git(&["switch", "-q", "topic"]);
        let sights = repository.sights(MayAskGit::No);
        session
            .known
            .ends(&long, &sights, ended, |_, _| switched_by_another);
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
    ] {
        let ran = everything_ran_from(&command, &elsewhere);
        let tops: Vec<String> = acting(&ran).into_iter().map(|call| call.tree.top).collect();
        assert_eq!(tops, [top.as_str()], "{command}");
    }
    let named = format!("git --git-dir={top}/.git commit -m x");
    let ran = everything_ran_from(&named, repository.dir.path());
    assert!(acting(&ran).is_empty());
}
