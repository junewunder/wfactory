use std::path::PathBuf;
use std::process::Command;

use test_services::MadeOnce;
use wf::report::shell::everything_ran_from;

use super::*;
use crate::git::answers::Answers;
use crate::git::{made_once, write_settings};

const MERGE: &str = "`git fetch origin topic` and then `git merge origin/topic`";

struct Clones {
    folder: tempfile::TempDir,
    answers: Answers,
}

impl Clones {
    fn new() -> Clones {
        static MADE: MadeOnce = MadeOnce::new();
        Clones::at_folder(made_once(&MADE, || Clones::made().folder))
    }

    fn where_theirs_was_fetched() -> Clones {
        static MADE: MadeOnce = MadeOnce::new();
        Clones::at_folder(made_once(&MADE, || {
            Clones::made_where_theirs_was_fetched().folder
        }))
    }

    fn at_folder(folder: tempfile::TempDir) -> Clones {
        Clones {
            folder,
            answers: Answers::default(),
        }
    }

    fn made() -> Clones {
        let clones = Clones::at_folder(tempfile::tempdir().unwrap());
        clones.git_in(".", &["init", "-q", "--bare", "-b", "main", "remote"]);
        for (name, author) in [("mine", "Mine"), ("theirs", "Theirs")] {
            clones.git_in(".", &["clone", "-q", "remote", name]);
            clones.git_in(name, &["remote", "set-url", "origin", "../remote"]);
            write_settings(
                &clones.folder.path().join(name),
                &[
                    ("user.name", author),
                    ("user.email", "test@localhost"),
                    ("commit.gpgSign", "false"),
                    ("push.default", "simple"),
                ],
            );
            if name == "mine" {
                clones.git_in(name, &["checkout", "-q", "-B", "main"]);
                clones.commit("mine", "Start");
                clones.git_in(name, &["push", "-q", "-u", "origin", "main"]);
                clones.git_in(name, &["remote", "set-head", "origin", "main"]);
            }
        }
        clones.git_in("mine", &["checkout", "-q", "-b", "topic"]);
        clones.commit("mine", "Fix the login");
        clones.git_in("mine", &["push", "-q", "-u", "origin", "topic"]);
        clones
    }

    fn made_where_theirs_was_fetched() -> Clones {
        let clones = Clones::made();
        clones.they_push("Explain the login");
        clones.git_in("mine", &["fetch", "-q"]);
        clones.amend();
        clones
    }

    fn they_push(&self, title: &str) {
        self.git_in("theirs", &["fetch", "-q"]);
        self.git_in("theirs", &["checkout", "-q", "-B", "topic", "origin/topic"]);
        self.commit("theirs", title);
        self.git_in("theirs", &["push", "-q", "origin", "topic"]);
    }

    fn at(&self, name: &str) -> PathBuf {
        self.folder.path().canonicalize().unwrap().join(name)
    }

    fn git_in(&self, name: &str, args: &[&str]) -> String {
        let mut command = Command::new("git");
        for variable in proof::POINTS_GIT_ELSEWHERE {
            command.env_remove(variable);
        }
        let output = command
            .args(args)
            .current_dir(self.at(name))
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commit(&self, name: &str, title: &str) {
        self.git_in(name, &["commit", "-q", "--allow-empty", "-m", title]);
    }

    fn amend(&self) {
        let args = ["commit", "-q", "--amend", "--allow-empty", "-m", "Fix it"];
        self.git_in("mine", &args);
    }

    fn found(&self, command: &str, refuses: Refuses) -> Option<Advice> {
        let folder = self.at("mine");
        let judges = || {
            let calls = everything_ran_from(command, &folder);
            judged(&calls, &folder, refuses).unwrap()
        };
        let found = self
            .answers
            .handed_in_while_nothing_changes_in(self.folder.path(), judges)?;
        assert_eq!(found.answer, Answer::Refuse);
        Some(found.advice)
    }

    fn refused(&self, command: &str) -> Advice {
        self.found(command, Refuses::WhatCouldDropCommits)
            .unwrap_or_else(|| panic!("{command} passes"))
    }

    fn passes(&self, command: &str) {
        let found = self.found(command, Refuses::WhatCouldDropCommits);
        assert_eq!(found, None, "{command}");
    }
}

#[test]
fn a_leased_push_over_a_fetched_commit_of_another_clone_is_refused_and_names_it() {
    let clones = Clones::where_theirs_was_fetched();
    for command in [
        "git push --force-with-lease",
        "git push --force-with-lease origin topic",
        "git push --force-with-lease=topic origin HEAD:topic",
        "git push --force-with-lease=topic:origin/topic origin topic",
        "git push --force-with-lease --force-if-includes",
        "git commit -q --amend -m x && git push --force-with-lease",
    ] {
        let Advice { reason, instead } = clones.refused(command);
        assert!(
            reason.contains("\"Explain the login\" by Theirs ("),
            "{command}: {reason}"
        );
        assert!(!reason.contains("Fix the login"), "{command}: {reason}");
        assert!(instead.contains(MERGE), "{command}: {instead}");
    }
}

#[test]
fn the_merge_a_refusal_gives_makes_the_plain_push_work() {
    let clones = Clones::where_theirs_was_fetched();
    clones.git_in("mine", &["fetch", "-q", "origin", "topic"]);
    clones.git_in("mine", &["merge", "-q", "--no-edit", "origin/topic"]);
    clones.passes("git push --force-with-lease");
    clones.git_in("mine", &["push", "-q"]);
}

#[test]
fn a_leased_push_over_the_clones_own_commit_passes_unless_every_forced_push_is_refused() {
    let clones = Clones::new();
    clones.amend();
    let leased = "git push --force-with-lease";
    clones.passes(leased);
    let strict = |command| clones.found(command, Refuses::EveryForcedPush);
    let Advice { reason, instead } = strict(leased).unwrap();
    assert!(reason.contains("allows no forced push"), "{reason}");
    assert!(reason.contains("\"Fix the login\" by Mine"), "{reason}");
    assert!(instead.contains(MERGE), "{instead}");
    assert_eq!(strict("git push origin topic"), None);
}

#[test]
fn a_commit_this_clone_pushed_from_no_branch_is_its_own() {
    let clones = Clones::new();
    clones.git_in("mine", &["checkout", "-q", "--detach"]);
    clones.commit("mine", "Made on no branch");
    clones.git_in("mine", &["push", "-q", "origin", "HEAD:topic"]);
    clones.amend();
    clones.passes("git push --force-with-lease origin HEAD:topic");
}

#[test]
fn a_branch_without_a_reflog_does_not_keep_the_guard_from_answering() {
    let clones = Clones::where_theirs_was_fetched();
    clones.git_in("mine", &["config", "core.logAllRefUpdates", "false"]);
    clones.git_in("mine", &["branch", "a-unlogged", "main"]);
    clones.git_in("mine", &["branch", "z-unlogged", "main"]);
    let reason = clones.refused("git push --force-with-lease").reason;
    assert!(reason.contains("Explain the login"), "{reason}");
}

#[test]
fn a_force_without_a_lease_is_refused_on_every_branch() {
    let clones = Clones::new();
    clones.amend();
    for command in [
        "git push -f",
        "git push --force origin topic",
        "git push origin +topic",
        "git push --force --force-with-lease",
        "git push -f origin \"$BRANCH\"",
        "cd \"$SOMEWHERE\" && git push -f",
        "git -c remote.origin.push=+refs/heads/topic:refs/heads/topic push",
    ] {
        let reason = clones.refused(command).reason;
        assert!(reason.contains("without a lease"), "{command}: {reason}");
    }
    let instead = clones.refused("git push -f").instead;
    assert!(instead.contains("--force-with-lease"), "{instead}");
    clones.commit("mine", "Later");
    clones.git_in("mine", &["push", "-q", "--force-with-lease"]);
    clones.commit("mine", "Last");
    let instead = clones.refused("git push -f").instead;
    assert!(instead.starts_with("Push without force"), "{instead}");
}

#[test]
fn the_default_branch_is_neither_forced_nor_deleted() {
    let clones = Clones::new();
    for command in [
        "git push origin +HEAD:main",
        "git push -fu origin main",
        "git push --force-with-lease origin HEAD:main",
        "git push --force-with-lease=main: origin HEAD:main",
        "git push origin :main",
        "git push -d origin refs/heads/main",
        "git push -d origin \"$OTHER\" main",
    ] {
        let reason = clones.refused(command).reason;
        assert!(reason.contains("main, the default branch"), "{reason}");
    }
    clones.passes("git push origin :topic");
    clones.git_in("mine", &["push", "-q", "origin", "main:trunk"]);
    clones.git_in("mine", &["remote", "set-head", "origin", "trunk"]);
    clones.passes("git push origin :main");
    let reason = clones.refused("git push origin :trunk").reason;
    assert!(reason.contains("trunk, the default branch"), "{reason}");
}

#[test]
fn a_mirroring_push_is_refused_also_when_a_setting_asks_for_it() {
    let clones = Clones::new();
    let settings = |command| {
        let calls = everything_ran_from(command, &clones.at("mine"));
        calls.iter().any(is_set_to_force)
    };
    assert!(!settings("git push"));
    for command in ["git push --mirror", "git push --mirror \"$REMOTE\""] {
        let reason = clones.refused(command).reason;
        assert!(reason.contains("mirroring"), "{reason}");
    }
    clones.git_in("mine", &["config", "remote.origin.mirror", "true"]);
    assert!(settings("git push"));
    assert!(clones.refused("git push").reason.contains("mirroring"));
}

#[test]
fn a_lease_that_cannot_be_judged_is_refused_with_what_to_write_instead() {
    let clones = Clones::new();
    clones.amend();
    let unknown = "git push --force-with-lease origin \"$BRANCH\"";
    let instead = clones.refused(unknown).instead;
    assert!(instead.contains("in plain words"), "{instead}");
    for expected in [
        "\"$(git ls-remote origin topic | cut -f1)\"",
        "1f2e3d4c5b6a",
    ] {
        let command = format!("git push --force-with-lease=topic:{expected} origin topic");
        let reason = clones.refused(&command).reason;
        assert!(reason.contains("no commit this clone has"), "{reason}");
    }
    clones.passes("git push --force-with-lease=new: origin HEAD:new");
}

#[test]
fn a_fetch_in_the_same_call_that_renews_the_lease_is_refused() {
    let clones = Clones::new();
    clones.git_in("mine", &["fetch", "-q", "origin", "topic"]);
    clones.git_in("mine", &["config", "remotes.both", "upstream origin"]);
    clones.amend();
    for fetch in [
        "git fetch",
        "git fetch -q origin",
        "git fetch origin topic",
        "git fetch origin main topic",
        "git fetch origin '+refs/heads/*:refs/remotes/origin/*'",
        "git fetch origin 'refs/heads/to*'",
        "git fetch ../remote '+refs/heads/*:refs/remotes/origin/*'",
        "git fetch origin \"$BRANCH\"",
        "git fetch --multiple upstream origin",
        "git fetch -m upstream origin",
        "git fetch --all",
        "git fetch both",
        "git remote update",
        "git remote update upstream origin",
        "git pull --rebase",
        "git pull --rebase origin",
        "git pull -s ort origin topic",
    ] {
        let command = format!("{fetch} && git rebase origin/main && git push --force-with-lease");
        let reason = clones.refused(&command).reason;
        assert!(reason.contains("renews the lease"), "{command}: {reason}");
    }
    for passes in [
        "git fetch origin main",
        "git fetch origin topical",
        "git fetch origin '+refs/heads/ma*:refs/remotes/origin/ma*'",
        "git fetch upstream",
        "git fetch --multiple upstream",
        "git remote update upstream",
        "git pull --rebase origin main",
    ] {
        clones.passes(&format!("{passes} && git push --force-with-lease"));
    }
    let own = clones.git_in("mine", &["rev-parse", "origin/topic"]);
    let expecting =
        |expected: &str| format!("git push --force-with-lease=topic:{expected} origin topic");
    for moves in [
        "origin/topic",
        "refs/remotes/origin/topic",
        "origin/topic~0",
        "FETCH_HEAD",
    ] {
        let command = format!("git fetch && {}", expecting(moves));
        let reason = clones.refused(&command).reason;
        assert!(reason.contains("renews the lease"), "{command}: {reason}");
    }
    for stays in [&own, &own[..12]] {
        clones.passes(&format!("git fetch && {}", expecting(stays)));
    }
    clones.passes(&format!(
        "git fetch origin main && {}",
        expecting("origin/topic")
    ));
    clones.passes("git push --force-with-lease && git fetch");
}

#[test]
fn a_pull_of_the_upstream_branch_renews_the_lease_on_every_branch_of_the_remote() {
    let clones = Clones::new();
    let args = ["branch", "-q", "--set-upstream-to=origin/main"];
    clones.git_in("mine", &args);
    clones.amend();
    let command = "git pull --rebase && git push --force-with-lease origin topic";
    let reason = clones.refused(command).reason;
    assert!(reason.contains("renews the lease"), "{reason}");
}

#[test]
fn a_leased_push_of_a_pattern_is_judged_for_each_branch_it_names() {
    let every = "'refs/heads/*:refs/heads/*'";
    let clones = Clones::where_theirs_was_fetched();
    let refused_for = |command: &str, why: &str| {
        let reason = clones.refused(command).reason;
        assert!(reason.contains(why), "{command}: {reason}");
    };
    let to_topic = "git push --force-with-lease origin 'refs/heads/to*:refs/heads/to*'";
    refused_for(to_topic, "\"Explain the login\" by Theirs (");
    for lease in ["--force-with-lease", "--force-with-lease=main"] {
        let command = format!("git push {lease} origin {every}");
        refused_for(&command, "main, the default branch");
    }
    let settings = ["config", "remote.origin.push", "refs/heads/*:refs/heads/*"];
    clones.git_in("mine", &settings);
    refused_for("git push --force-with-lease", "main, the default branch");
    clones.git_in("mine", &["checkout", "-q", "--detach"]);
    clones.git_in("mine", &["branch", "-q", "-D", "main"]);
    refused_for("git push --force-with-lease", "\"Explain the login\"");

    let clones = Clones::new();
    clones.amend();
    clones.passes(to_topic);
}

#[test]
fn a_push_that_overwrites_no_branch_passes() {
    let clones = Clones::where_theirs_was_fetched();
    clones.git_in("mine", &["tag", "v1"]);
    for command in [
        "git push",
        "git push -o ci.skip",
        "git push -n -f",
        "git push -f origin v1",
        "ssh host git push -f",
    ] {
        clones.passes(command);
    }
}

#[test]
fn the_guard_goes_by_the_last_fetch_and_needs_no_remote() {
    let clones = Clones::new();
    clones.amend();
    clones.they_push("Not fetched yet");
    let leased = "git push --force-with-lease";
    clones.passes(leased);
    clones.git_in("mine", &["fetch", "-q"]);
    std::fs::rename(clones.at("remote"), clones.at("gone")).unwrap();
    let reason = clones.refused(leased).reason;
    assert!(reason.contains("Not fetched yet"), "{reason}");
}

#[test]
fn the_merge_is_given_for_the_checkout_the_push_runs_in() {
    let clones = Clones::where_theirs_was_fetched();
    let folder = clones.at("theirs");
    let calls = everything_ran_from("git -C ../mine push --force-with-lease", &folder);
    let found = judged(&calls, &folder, Refuses::WhatCouldDropCommits).unwrap();
    let instead = found.unwrap().advice.instead;
    let merge = format!("git -C {} merge origin/topic", clones.at("mine").display());
    assert!(instead.contains(&merge), "{instead}");
}

#[test]
fn both_guards_are_right_about_their_examples() {
    for guard in [guard(), every_forced_push()] {
        assert_eq!(wf::guard::faults(&[guard]), [""; 0]);
    }
}
