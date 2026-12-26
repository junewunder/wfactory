use std::path::PathBuf;
use std::process::Command;

use test_services::MadeOnce;
use wf::guard::Advice;
use wf::report::shell::{everything_ran_from, files_written};

use super::judged::{Rules, judged};
use super::*;
use crate::git::answers::Answers;
use crate::git::{MadeFolder, write_settings};

struct Releases;

impl HeldBranches for Releases {
    const BESIDE_THE_DEFAULT: &'static [&'static str] = &["release/*"];
    const COMMITTED_DIRECTLY: &'static [&'static str] = &["docs/**", "NEWS.md"];
}

struct Broken;

impl HeldBranches for Broken {
    const BESIDE_THE_DEFAULT: &'static [&'static str] = &["release/[a"];
    const COMMITTED_DIRECTLY: &'static [&'static str] = &["docs/[b"];
}

struct Clone {
    folder: MadeFolder,
    answers: Answers,
}

impl Clone {
    fn at_folder(folder: MadeFolder) -> Clone {
        Clone {
            folder,
            answers: Answers::default(),
        }
    }

    fn whose_default_is(branch: &str, made_once: &MadeOnce) -> Clone {
        Clone::at_folder(MadeFolder::copy_of(made_once, |folder| {
            Clone::at_folder(folder).pushes_to(branch);
        }))
    }

    fn pushes_to(&self, branch: &str) {
        let clone = self;
        clone.git_in(".", &["init", "-q", "--bare", "-b", branch, "remote"]);
        clone.git_in(".", &["init", "-q", "-b", branch, "mine"]);
        write_settings(
            &clone.folder.path().join("mine"),
            &[
                ("user.name", "Ada"),
                ("user.email", "a@example.com"),
                ("commit.gpgSign", "false"),
                ("core.editor", "true"),
            ],
        );
        clone.writes("a.rs", "1\n");
        clone.git(&["add", "."]);
        clone.git(&["commit", "-q", "-m", "Start"]);
        clone.git(&["remote", "add", "origin", "../remote"]);
        clone.git(&["push", "-q", "-u", "origin", branch]);
        clone.git(&["remote", "set-head", "origin", branch]);
    }

    fn new() -> Clone {
        static MADE: MadeOnce = MadeOnce::new();
        Clone::whose_default_is("main", &MADE)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.folder.path().canonicalize().unwrap().join(name)
    }

    fn writes(&self, file: &str, text: &str) {
        let file = self.at("mine").join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn commits(&self, file: &str, text: &str) {
        self.writes(file, text);
        self.git(&["add", "."]);
        self.git(&["commit", "-q", "-m", text]);
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_in("mine", args)
    }

    fn git_in(&self, name: &str, args: &[&str]) -> String {
        let (went, said) = self.tries(name, "git", args);
        assert!(went, "git {args:?}: {said}");
        said
    }

    fn tries(&self, name: &str, program: &str, args: &[&str]) -> (bool, String) {
        let mut command = Command::new(program);
        for variable in proof::POINTS_GIT_ELSEWHERE {
            command.env_remove(variable);
        }
        let output = command
            .args(args)
            .current_dir(self.at(name))
            .output()
            .unwrap();
        let said = [output.stdout, output.stderr].concat();
        let said = String::from_utf8(said).unwrap().trim().to_owned();
        (output.status.success(), said)
    }

    fn told_from<H: HeldBranches>(&self, name: &str, command: &str) -> Option<Advice> {
        let folder = self.at(name);
        let written = files_written(command, &folder).named;
        let written: Vec<PathBuf> = written.iter().map(|file| folder.join(file)).collect();
        let written: Vec<&std::path::Path> = written.iter().map(PathBuf::as_path).collect();
        let calls = everything_ran_from(command, &folder);
        self.answers
            .handed_in_while_nothing_changes_in(self.folder.path(), || {
                judged(&calls, &folder, &written, &Rules::of::<H>().unwrap()).unwrap()
            })
    }

    #[track_caller]
    fn refused(&self, command: &str) -> Advice {
        self.told_from::<Releases>("mine", command)
            .unwrap_or_else(|| panic!("{command} passes"))
    }

    #[track_caller]
    fn passes(&self, command: &str) {
        let told = self.told_from::<Releases>("mine", command);
        assert_eq!(told, None, "{command}");
    }

    #[track_caller]
    fn runs_what_is_told(&self, advice: &Advice) {
        let command = advice.instead.split('`').nth(1).unwrap();
        let (went, said) = self.tries("mine", "sh", &["-c", command]);
        assert!(went, "{command}: {said}");
    }
}

#[test]
fn a_commit_on_the_default_branch_is_refused_and_passes_after_the_command_given() {
    let clone = Clone::new();
    clone.writes("a.rs", "2\n");
    for command in [
        "git commit -am x",
        "git add a.rs && git commit -m x",
        "git commit --amend --no-edit",
        "bash -c 'git commit -am x'",
        "git merge topic",
        "git merge --ff-only topic",
        "git cherry-pick topic",
        "git cherry-pick -m1 topic",
        "git revert HEAD",
    ] {
        let Advice { reason, instead } = clone.refused(command);
        assert!(
            reason.contains("main, the default branch of origin"),
            "{reason}"
        );
        assert!(instead.contains("`git switch -c NAME`"), "{instead}");
    }
    clone.runs_what_is_told(&clone.refused("git commit -am x"));
    clone.passes("git commit -am x");
    assert_eq!(clone.git(&["diff", "--name-only"]), "a.rs");
}

#[test]
fn the_branch_is_followed_through_the_switches_of_one_call() {
    let clone = Clone::new();
    clone.git(&["branch", "topic"]);
    for passes in [
        "git switch -c fix && git commit -m x",
        "git checkout -b fix && git commit -m x && git push -u origin HEAD",
        "git switch -c fix && git commit -m x && git push -u origin fix",
        "git switch -c fix && git commit -m x && git push",
        "git switch -c fix origin/not-fetched-yet && git commit -m x",
        "git switch topic && git merge main && git push",
        "git checkout --detach main && git commit -m x",
        "git branch -m fix && git commit -m x && git push -u origin HEAD",
        "git worktree add -b fix ../other && cd ../other && git commit -m x",
        "git switch main && git switch topic && git switch - && git switch - && git commit -m x",
    ] {
        clone.passes(passes);
    }
    for refused in [
        "git switch -c fix && git commit -m x && git push origin HEAD:main",
        "git switch -c fix && git commit -m x && git push origin main",
        "git switch -c fix && git commit -m x && git push --all",
        "git switch -c fix && git commit -m x && git switch - && git merge fix",
        "git commit -m x && git switch -c fix",
        "git checkout HEAD && git commit -m x",
    ] {
        clone.refused(refused);
    }
    clone.git(&["switch", "-q", "topic"]);
    clone.passes("git commit -m x && git push");
    for refused in [
        "git switch main && git commit -m x",
        "git switch main && git push",
    ] {
        clone.refused(refused);
    }
    clone.writes("a.rs", "2\n");
    let advice = clone.refused("git switch main && git merge topic");
    assert!(advice.instead.contains("`git switch -c NAME main`"));
    clone.runs_what_is_told(&advice);
    clone.passes("git commit -am x");
}

#[test]
fn a_command_that_ends_on_the_same_branch_does_not_hide_the_commit_after_it() {
    let clone = Clone::new();
    clone.git(&["branch", "topic"]);
    clone.git(&["config", "alias.co", "checkout"]);
    clone.git(&["config", "alias.up", "pull --rebase"]);
    for refused in [
        "git pull --rebase && git commit -am x",
        "git pull --rebase && git push",
        "git pull --rebase && git commit -am x && git push",
        "git pull -r origin main && git push origin HEAD",
        "git up && git commit -am x",
        "git update-index --chmod=+x a.rs && git commit -m x",
        "git submodule update --init && git commit -am x",
        "git lfs track '*.bin' && git commit -am x",
        "git rebase --onto origin/new origin/old && git push",
        "git branch -m topic other && git commit -am x",
        "git symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/main && git commit -am x",
    ] {
        clone.refused(refused);
    }
    for passes in [
        "git co -b fix && git commit -am x",
        "git branch -m main fix && git commit -am x",
        "git rebase origin/new topic && git push origin HEAD",
        "git fetch && git switch not-fetched-yet && git commit -am x",
        "git branch fix && git symbolic-ref HEAD refs/heads/fix && git commit -am x",
        "git stash branch fix && git commit -am x",
        "git bisect start HEAD HEAD~3 && git commit -am x",
    ] {
        clone.passes(passes);
    }
}

#[test]
fn the_command_given_starts_where_the_switch_would_have() {
    let clone = Clone::new();
    clone.git(&["switch", "-q", "-c", "topic"]);
    clone.commits("a.rs", "2");
    clone.commits("a.rs", "3");
    let topic = clone.git(&["rev-parse", "topic"]);
    let before = clone.git(&["rev-parse", "topic~1"]);
    let main = clone.git(&["rev-parse", "main"]);
    clone.git(&["branch", "-q", "-D", "main"]);
    clone.git(&["branch", "-q", "base", "origin/main"]);
    for (command, told, starts_at) in [
        ("git switch -c release/1 && git commit -m x", "NAME", &topic),
        ("git checkout -qb release/1 && git push", "NAME", &topic),
        (
            "git switch -c release/1 base && git commit -m x",
            "NAME base",
            &main,
        ),
        (
            "git switch base && git switch -c release/1 && git commit -m x",
            "NAME base",
            &main,
        ),
        (
            "git checkout --detach topic && git switch -c release/1 HEAD~1 && git commit -m x",
            "NAME 'topic~1'",
            &before,
        ),
        ("git switch -c main && git commit -m x", "NAME", &topic),
        (
            "git switch main && git commit -m x",
            "NAME origin/main",
            &main,
        ),
        ("git checkout main && git push", "NAME origin/main", &main),
        (
            "git switch --track origin/main && git commit -m x",
            "NAME origin/main",
            &main,
        ),
    ] {
        let advice = clone.refused(command);
        let told = format!("`git switch -c {told}`");
        assert!(advice.instead.contains(&told), "{command}: {advice:?}");
        clone.runs_what_is_told(&advice);
        assert_eq!(clone.git(&["branch", "--show-current"]), "NAME");
        assert_eq!(&clone.git(&["rev-parse", "HEAD"]), starts_at, "{command}");
        clone.passes("git commit -m x");
        clone.git(&["switch", "-q", "topic"]);
        clone.git(&["branch", "-q", "-D", "NAME"]);
    }
}

#[test]
fn a_push_to_the_address_of_a_remote_is_a_push_to_that_remote() {
    let clone = Clone::new();
    clone.git_in(".", &["init", "-q", "--bare", "elsewhere"]);
    clone.git(&["switch", "-q", "-c", "topic"]);
    clone.commits("a.rs", "2");
    let whole = clone.at("remote").display().to_string();
    for address in [
        "../remote",
        "../remote/",
        &whole,
        &format!("file://{whole}"),
    ] {
        let advice = clone.refused(&format!("git push {address} HEAD:main"));
        assert!(advice.reason.contains("main, the default branch of origin"));
        assert!(advice.instead.contains("`git push -u origin topic`"));
        clone.passes(&format!("git push {address} HEAD:topic"));
    }
    clone.passes("git push ../elsewhere HEAD:main");
    clone.git(&["remote", "set-url", "--push", "origin", "../elsewhere"]);
    clone.refused("git push ../elsewhere HEAD:main");
    clone.refused("git push ../remote HEAD:main");

    clone.git(&["config", "--unset", "remote.origin.pushurl"]);
    clone.git(&["config", "url.https://example.com/.insteadOf", "ex:"]);
    clone.git(&["remote", "set-url", "origin", "git@example.com:ada/toy.git"]);
    for address in [
        "git@example.com:ada/toy.git",
        "https://example.com/ada/toy",
        "https://token@example.com/ada/toy.git",
        "ssh://git@example.com/ada/toy.git",
        "ex:ada/toy",
    ] {
        clone.refused(&format!("git push {address} HEAD:main"));
    }
    clone.passes("git push https://example.com/grace/toy.git HEAD:main");
    clone.passes("git push https://example.org/ada/toy.git HEAD:main");
}

#[test]
fn a_push_to_the_default_branch_is_refused_from_any_branch() {
    let clone = Clone::new();
    let own = clone.refused("git push").instead;
    assert!(
        own.contains("`git push origin main:refs/heads/NAME`"),
        "{own}"
    );
    clone.runs_what_is_told(&clone.refused("git push"));
    clone.git(&["switch", "-q", "-c", "topic"]);
    clone.commits("a.rs", "2");
    for command in [
        "git push origin HEAD:main",
        "git push origin topic:refs/heads/main",
        "git push -f origin +HEAD:main",
        "git push origin main",
        "git push --all",
        "git push --mirror",
        "git push origin 'refs/heads/*:refs/heads/*'",
    ] {
        let reason = clone.refused(command).reason;
        assert!(reason.contains("would write to main, the default branch"));
    }
    let deletes = clone.refused("git push origin :main").reason;
    assert!(deletes.contains("would delete main"), "{deletes}");
    for command in [
        "git push",
        "git push -u origin HEAD",
        "git push origin HEAD:topic",
        "git push -n origin HEAD:main",
        "git push origin HEAD:refs/tags/main",
        "ssh host git push origin main",
    ] {
        clone.passes(command);
    }
    let advice = clone.refused("git push origin HEAD:main");
    assert!(advice.instead.contains("`git push -u origin topic`"));
    clone.runs_what_is_told(&advice);
    clone.git(&["config", "push.default", "upstream"]);
    clone.git(&["branch", "-q", "--set-upstream-to=origin/main"]);
    clone.refused("git push");
}

#[test]
fn catching_up_with_the_remote_and_ending_a_merge_pass() {
    let clone = Clone::new();
    for command in [
        "git pull --ff-only",
        "git fetch && git merge --ff-only",
        "git fetch && git merge --ff-only origin/main",
        "git merge --ff-only @{u}",
        "git merge --abort",
        "git cherry-pick -xn topic",
        "git merge --squash topic",
        "git commit --dry-run",
        "git status && git log",
        "git -C .. commit -m x",
    ] {
        clone.passes(command);
    }
}

#[test]
fn the_default_branch_is_the_one_the_remote_names_and_unknown_without_that() {
    let clone = Clone::whose_default_is("trunk", &MadeOnce::new());
    assert!(
        clone
            .refused("git commit -m x")
            .reason
            .contains("trunk, the default")
    );
    clone.passes("git switch -c main && git commit -m x");
    clone.git(&["remote", "set-head", "origin", "--delete"]);
    for command in ["git commit -m x", "git push origin HEAD:trunk", "git push"] {
        clone.passes(command);
    }
}

#[test]
fn a_branch_the_factory_names_is_held_where_there_is_a_remote() {
    let clone = Clone::new();
    clone.git(&["switch", "-q", "-c", "release/1"]);
    let only_default = clone.told_from::<OnlyTheDefault>("mine", "git commit -m x");
    assert_eq!(only_default, None);
    let reason = clone.refused("git commit -m x").reason;
    assert!(
        reason.contains("release/1, which this project holds"),
        "{reason}"
    );
    clone.refused("git push origin HEAD:release/2");
    clone.passes("git push origin HEAD:release/2/fix");
    clone.git(&["remote", "remove", "origin"]);
    clone.passes("git commit -m x");
}

#[test]
fn what_may_be_committed_directly_is_committed_and_pushed_and_nothing_beside_it() {
    let clone = Clone::new();
    let direct = "echo 1 > docs/a.md && git add docs && git commit -m x && git push";
    clone.passes(direct);
    clone.writes("a.rs", "2\n");
    clone.passes(direct);
    clone.writes("NEWS.md", "1\n");
    clone.passes("git fetch && git add NEWS.md && git commit -m x");
    for refused in [
        "echo 1 > docs/a.md && git add . && git commit -m x",
        "echo 1 > docs/a.md && git commit -am x",
        "echo 1 > docs/a.md && git mv a.rs b.rs && git commit -m x",
        "git commit -m x",
        "git push",
    ] {
        clone.refused(refused);
    }
    let without = clone.told_from::<OnlyTheDefault>("mine", direct);
    assert!(without.is_some());

    clone.git(&["checkout", "-q", "a.rs"]);
    clone.writes("docs/a.md", "1\n");
    clone.git(&["add", "."]);
    clone.passes("git commit -m x");
    clone.refused("git commit --amend -m x");
    clone.git(&["commit", "-q", "-m", "x"]);
    clone.passes("git push origin main");
    clone.refused("git push -f origin main");
    clone.commits("a.rs", "3");
    clone.refused("git push origin main");
}

#[test]
fn a_merge_under_way_is_kept_on_the_new_branch() {
    let clone = Clone::new();
    clone.git(&["switch", "-q", "-c", "topic"]);
    clone.commits("a.rs", "2");
    clone.git(&["switch", "-q", "main"]);
    clone.commits("a.rs", "3");
    let (merged, _) = clone.tries("mine", "git", &["merge", "topic"]);
    assert!(!merged);
    clone.writes("a.rs", "4\n");
    let command = "git commit -am x";
    let advice = clone.refused(command);
    assert!(
        advice.instead.contains("keeps the merge under way"),
        "{}",
        advice.instead
    );
    clone.runs_what_is_told(&advice);
    clone.passes(command);
    clone.git(&["commit", "-q", "-am", "x"]);
    assert_eq!(clone.git(&["branch", "--show-current"]), "NAME");
    let parents = clone.git(&["log", "-1", "--format=%P"]);
    assert_eq!(parents.split(' ').count(), 2);
}

#[test]
fn the_command_names_the_checkout_when_the_session_is_elsewhere() {
    let clone = Clone::new();
    let told = clone.told_from::<OnlyTheDefault>("remote", "git -C ../mine commit -m x");
    let command = format!("`git -C {} switch -c NAME`", clone.at("mine").display());
    let instead = told.unwrap().instead;
    assert!(instead.contains(&command), "{instead}");
}

#[test]
fn a_glob_that_cannot_be_read_is_a_fault_of_the_guard() {
    let faults = wf::guard::faults(&[guard_for::<Broken>()]);
    assert_eq!(faults.len(), 2, "{faults:?}");
    assert!(faults[0].contains("release/[a"), "{faults:?}");
    assert!(faults[1].contains("docs/[b"), "{faults:?}");
}
