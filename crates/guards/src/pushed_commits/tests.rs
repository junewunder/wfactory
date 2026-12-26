use std::path::PathBuf;
use std::process::Command;

use test_services::MadeOnce;
use wf::report::shell::everything_ran_from;

use super::*;
use crate::git::answers::Answers;
use crate::git::{MadeFolder, write_settings};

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

    fn copy_of(made_once: &MadeOnce, make: impl FnOnce(&Clone)) -> Clone {
        Clone::at_folder(MadeFolder::copy_of(made_once, |folder| {
            make(&Clone::at_folder(folder));
        }))
    }

    fn on_a_pushed_branch() -> Clone {
        static MADE: MadeOnce = MadeOnce::new();
        Clone::copy_of(&MADE, Clone::pushes_a_branch)
    }

    fn pushes_a_branch(&self) {
        let clone = self;
        clone.git_in(".", &["init", "-q", "--bare", "-b", "main", "remote"]);
        clone.git_in(".", &["init", "-q", "-b", "main", "mine"]);
        write_settings(
            &clone.folder.path().join("mine"),
            &[
                ("user.name", "Ada"),
                ("user.email", "test@localhost"),
                ("commit.gpgSign", "false"),
                ("pull.rebase", "false"),
            ],
        );
        clone.git(&["remote", "add", "origin", "../remote"]);
        clone.commit("Start");
        clone.git(&["push", "-q", "-u", "origin", "main"]);
        clone.git(&["checkout", "-q", "-b", "topic"]);
        clone.commit("First");
        clone.commit("Second");
        clone.git(&["push", "-q", "-u", "origin", "topic"]);
        clone.git(&["checkout", "-q", "main"]);
        clone.commit("Moved on");
        clone.git(&["push", "-q"]);
        clone.git(&["checkout", "-q", "topic"]);
    }

    fn on_a_new_branch() -> Clone {
        static MADE: MadeOnce = MadeOnce::new();
        Clone::copy_of(&MADE, |clone| {
            clone.pushes_a_branch();
            let from = "origin/main~1";
            clone.git(&["checkout", "-q", "--no-track", "-b", "new", from]);
            clone.commit("One");
            clone.commit("Two");
            clone.commit("Three");
        })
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

    fn git(&self, args: &[&str]) -> String {
        self.git_in("mine", args)
    }

    fn commit(&self, title: &str) {
        std::fs::write(self.at("mine").join(title), title).unwrap();
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", title]);
    }

    fn found(&self, command: &str, custom: &Custom) -> Option<Advice> {
        self.found_from("mine", command, custom)
    }

    fn found_from(&self, name: &str, command: &str, custom: &Custom) -> Option<Advice> {
        let folder = self.at(name);
        self.answers
            .handed_in_while_nothing_changes_in(self.folder.path(), || {
                let calls = everything_ran_from(command, &folder);
                let here: Vec<_> = calls.iter().filter(|found| is_here(found)).collect();
                judged(&here, calls.len(), &folder, custom).unwrap()
            })
    }

    fn refused(&self, command: &str) -> Advice {
        self.found(command, &nothing_custom())
            .unwrap_or_else(|| panic!("{command} passes"))
    }

    fn passes(&self, command: &str) {
        assert_eq!(self.found(command, &nothing_custom()), None, "{command}");
    }
}

fn nothing_custom() -> Custom {
    Custom {
        rewritten: GlobSet::empty(),
        squashes: false,
    }
}

#[test]
fn an_amend_is_refused_only_while_the_last_commit_is_pushed() {
    let clone = Clone::on_a_pushed_branch();
    std::fs::write(clone.at("mine").join("First"), "more").unwrap();
    for command in [
        "git commit --amend -a --no-edit",
        "git commit -a --amend -m \"$MESSAGE\"",
        "git add . && git commit --amend --no-edit",
        "git push && git commit --amend --no-edit",
        "git -C ../mine commit --am -a",
    ] {
        let Advice { reason, instead } = clone.refused(command);
        let told = "origin/topic already has: \"Second\" by Ada (";
        assert!(reason.contains(told), "{command}: {reason}");
        let plain = "`git commit -m 'WHAT THIS CHANGES'`";
        assert!(instead.contains(plain), "{command}: {instead}");
    }
    clone.passes("git commit -am Third && git commit --amend --no-edit");
    clone.commit("Third");
    clone.passes("git commit --amend --no-edit");
    clone.passes("git add . && git commit --amend -m 'Say more'");
}

#[test]
fn an_amend_of_the_message_alone_is_not_told_to_commit_nothing() {
    let clone = Clone::on_a_pushed_branch();
    let instead = clone.refused("git commit --amend -m Better").instead;
    assert!(instead.starts_with("Nothing is staged"), "{instead}");
}

#[test]
fn a_project_that_squashes_is_given_a_fixup() {
    let clone = Clone::on_a_pushed_branch();
    let custom = Custom {
        squashes: true,
        ..nothing_custom()
    };
    let command = "git add . && git commit --amend --no-edit";
    let instead = clone.found(command, &custom).unwrap().instead;
    let head = clone.git(&["rev-parse", "HEAD"]);
    let fixup = format!("`git commit --fixup={head}`");
    assert!(instead.contains(&fixup), "{instead}");
}

#[test]
fn a_rebase_passes_while_no_commit_it_moves_is_pushed() {
    let clone = Clone::on_a_new_branch();
    let rebase = "git rebase origin/main";
    clone.passes(rebase);
    clone.git(&["push", "-q", "origin", "new~2:refs/heads/new"]);
    let Advice { reason, instead } = clone.refused(rebase);
    let told = "origin/new already has: \"One\" by Ada";
    assert!(reason.contains(told), "{reason}");
    assert!(!reason.contains("\"Two\""), "{reason}");
    assert!(instead.contains("`git merge origin/main`"), "{instead}");
    for command in [
        "git rebase --onto origin/main HEAD~3",
        "git rebase main new",
        "git rebase --root",
        "git rebase -i HEAD~3",
        "git checkout topic && git rebase origin/main",
        "git switch topic && git rebase -i HEAD~1",
    ] {
        clone.refused(command);
    }
    for command in [
        "git rebase -i HEAD~2",
        "git rebase --onto origin/main HEAD~2",
        "git commit --allow-empty -m Four && git rebase -i HEAD~3",
        "git rebase \"$BASE\"",
    ] {
        clone.passes(command);
    }
}

#[test]
fn the_merge_a_refused_rebase_gives_makes_the_plain_push_work() {
    let clone = Clone::on_a_pushed_branch();
    let instead = clone.refused("git rebase origin/main").instead;
    assert!(instead.contains("`git merge origin/main`"), "{instead}");
    clone.git(&["merge", "-q", "--no-edit", "origin/main"]);
    clone.git(&["push", "-q"]);
}

#[test]
fn a_rebase_of_pushed_commits_in_place_names_the_ones_that_may_still_be_rewritten() {
    let clone = Clone::on_a_pushed_branch();
    let pushed = clone.git(&["rev-parse", "HEAD"]);
    clone.commit("Third");
    let instead = clone.refused("git rebase -i HEAD~2").instead;
    let still = format!("git rebase -i {pushed}");
    assert!(instead.contains(&still), "{instead}");
    clone.passes(&still);
}

#[test]
fn a_rebase_after_a_fetch_is_judged_as_if_the_fetch_moved_the_base() {
    let clone = Clone::on_a_pushed_branch();
    clone.git(&["checkout", "-q", "-b", "straight", "origin/main"]);
    clone.commit("Fourth");
    clone.git(&["push", "-q", "-u", "origin", "straight"]);
    clone.passes("git rebase origin/main");
    let fetched = "git fetch && git rebase origin/main";
    let instead = clone.refused(fetched).instead;
    assert!(instead.contains("`git merge origin/main`"), "{instead}");
}

#[test]
fn a_rebase_under_way_can_be_finished_and_its_stops_worked_on() {
    let clone = Clone::on_a_pushed_branch();
    for how in ["--continue", "--abort", "--skip", "--quit"] {
        clone.passes(&format!("git rebase {how}"));
    }
    let edits = "sequence.editor=sed -i.old s/^pick/edit/";
    clone.git(&["-c", edits, "rebase", "-q", "-i", "HEAD~2"]);
    for command in [
        "git commit --amend --no-edit",
        "git reset HEAD^",
        "git rebase --continue",
        "git commit --amend --no-edit && git rebase --continue",
    ] {
        clone.passes(command);
    }
    clone.git(&["rebase", "--abort"]);
    clone.refused("git commit --amend --no-edit");
}

#[test]
fn a_pull_that_rebases_counts_the_local_commits_only() {
    let clone = Clone::on_a_pushed_branch();
    clone.passes("git pull --rebase");
    clone.commit("Third");
    clone.passes("git pull --rebase");
    clone.passes("git pull --rebase origin topic");
    clone.passes("git pull origin main");
    let onto_main = "git pull --rebase origin main";
    let Advice { reason, instead } = clone.refused(onto_main);
    assert!(!reason.contains("Third"), "{reason}");
    let merge = "`git pull --no-rebase origin main`";
    assert!(instead.contains(merge), "{instead}");
    clone.refused("git -c pull.rebase=true pull origin main");
    clone.git(&["config", "pull.rebase", "true"]);
    clone.refused("git pull origin main");
    clone.passes("git pull --ff-only origin main");
    clone.git(&["config", "branch.topic.rebase", "false"]);
    clone.passes("git pull origin main");
    clone.git(&["checkout", "-q", "main"]);
    clone.refused("git checkout topic && git pull --rebase origin main");
}

#[test]
fn a_reset_that_takes_off_pushed_commits_is_refused_and_one_of_files_passes() {
    let clone = Clone::on_a_pushed_branch();
    for command in ["git reset --soft HEAD~2", "git reset HEAD^"] {
        let Advice { reason, instead } = clone.refused(command);
        let told = "commits off topic that origin/topic already has";
        assert!(reason.contains(told), "{reason}");
        assert!(instead.contains("git revert --no-edit"), "{instead}");
    }
    for command in [
        "git reset First",
        "git reset -- First",
        "git reset HEAD~1 First",
        "git reset --hard",
        "git reset --hard origin/topic",
        "git commit --allow-empty -m Third && git reset --soft HEAD~1",
        "git switch -c other && git reset --hard main",
    ] {
        clone.passes(command);
    }
    let pushed = clone.git(&["rev-parse", "HEAD"]);
    clone.commit("Third");
    clone.passes("git reset --soft HEAD~1");
    let instead = clone.refused("git reset --hard HEAD~2").instead;
    let still = format!("git reset --hard {pushed}");
    assert!(instead.contains(&still), "{instead}");
    clone.passes(&still);
}

#[test]
fn a_reset_that_undoes_a_local_merge_of_a_pushed_branch_passes() {
    let clone = Clone::on_a_pushed_branch();
    clone.git(&["checkout", "-q", "main"]);
    clone.git(&["merge", "-q", "--no-edit", "topic"]);
    clone.passes("git reset --hard HEAD~1");
    clone.passes("git reset --hard origin/main");
    clone.git(&["checkout", "-q", "--detach"]);
    clone.passes("git reset --hard topic~1");
}

#[test]
fn a_branch_that_matches_a_named_pattern_is_left_alone() {
    let clone = Clone::on_a_pushed_branch();
    clone.git(&["branch", "-q", "-m", "patches/login"]);
    let custom = Custom {
        rewritten: globs(&["patches/*"]).unwrap(),
        squashes: false,
    };
    for command in [
        "git commit --amend --no-edit",
        "git rebase origin/main",
        "git reset --soft HEAD~2",
        "git pull --rebase origin main",
    ] {
        clone.refused(command);
        assert_eq!(clone.found(command, &custom), None, "{command}");
    }
    clone.git(&["checkout", "-q", "main"]);
    let elsewhere = "git rebase main patches/login";
    assert_eq!(clone.found(elsewhere, &custom), None);
    assert!(clone.found("git commit --amend", &custom).is_some());
}

#[test]
fn the_way_out_is_given_for_the_checkout_the_command_runs_in() {
    let clone = Clone::on_a_pushed_branch();
    let folder = clone.at("remote");
    let calls = everything_ran_from("git -C ../mine rebase origin/main", &folder);
    let here: Vec<_> = calls.iter().collect();
    let advice = judged(&here, 1, &folder, &nothing_custom()).unwrap();
    let merge = format!("git -C {} merge origin/main", clone.at("mine").display());
    let instead = advice.unwrap().instead;
    assert!(instead.contains(&merge), "{instead}");
}

#[test]
fn a_rebase_is_judged_in_the_checkout_that_relative_flags_lead_to() {
    let clone = Clone::on_a_pushed_branch();
    std::fs::create_dir(clone.at("mine").join("inner")).unwrap();
    for (from, flags) in [
        (".", "-C mine"),
        (".", "--git-dir=mine/.git --work-tree=mine"),
        (".", "--git-dir mine/.git"),
        ("mine/inner", "-C .."),
        ("mine/inner", "--git-dir=../.git"),
    ] {
        for command in ["rebase origin/main", "pull --rebase origin main"] {
            let command = format!("git {flags} {command}");
            let found = clone.found_from(from, &command, &nothing_custom());
            assert!(found.is_some(), "{command} in {from}");
        }
    }
    let command = "git --git-dir=mine/.git rebase origin/main";
    let found = clone.found_from(".", command, &nothing_custom()).unwrap();
    let git_dir = format!("git --git-dir={}", clone.at("mine/.git").display());
    assert!(found.instead.contains(&git_dir), "{}", found.instead);
}

#[test]
fn a_branch_named_like_a_tracked_file_is_judged() {
    let clone = Clone::on_a_pushed_branch();
    clone.git(&["checkout", "-q", "-b", "docs"]);
    clone.commit("docs");
    clone.git(&["push", "-q", "-u", "origin", "docs"]);
    clone.refused("git rebase --root docs");
    clone.git(&["checkout", "-q", "--detach"]);
    for command in [
        "git checkout docs && git commit --amend --no-edit",
        "git checkout docs && git reset --hard HEAD~1",
        "git checkout docs && git rebase --root",
        "git checkout docs && git rebase origin/main",
    ] {
        clone.refused(command);
    }
}

#[test]
fn the_way_out_after_a_switch_switches_first() {
    let clone = Clone::on_a_pushed_branch();
    let pushed = clone.git(&["rev-parse", "HEAD"]);
    clone.commit("Third");
    clone.git(&["checkout", "-q", "main"]);
    let first = "`git switch topic && git";
    let rebase = format!("{first} rebase -i {pushed}`");
    for (command, ways) in [
        (
            "git switch topic && git reset --hard HEAD~2",
            vec![
                format!("{first} reset --hard {pushed}`"),
                format!("{first} revert --no-edit 'topic~2..HEAD'`"),
                String::from("`git switch -c NEW-BRANCH 'topic~2'`"),
            ],
        ),
        (
            "git switch topic && git rebase -i HEAD~2",
            vec![rebase.clone()],
        ),
        ("git rebase -i topic~2 topic", vec![rebase]),
        (
            "git rebase HEAD topic",
            vec![format!("{first} merge main`")],
        ),
        (
            "git switch topic && git pull --rebase origin main",
            vec![format!("{first} pull --no-rebase origin main`")],
        ),
    ] {
        let instead = clone.refused(command).instead;
        for way in ways {
            assert!(instead.contains(&way), "{command}: {instead}");
        }
    }
    clone.git(&["branch", "-q", "-f", "topic", &pushed]);
    let amend = "git switch topic && git add . && git commit --amend --no-edit";
    let instead = clone.refused(amend).instead;
    assert!(instead.contains(&format!("{first} commit -m")), "{instead}");
    clone.git(&["checkout", "-q", "topic"]);
    let instead = clone
        .refused("git switch topic && git reset HEAD~1")
        .instead;
    assert!(!instead.contains("git switch topic"), "{instead}");
}

#[test]
fn what_the_call_itself_pushes_first_counts_as_pushed() {
    let clone = Clone::on_a_pushed_branch();
    clone.commit("Third");
    for command in [
        "git push && git commit --amend --no-edit",
        "git push origin HEAD && git commit --amend --no-edit",
        "git commit -am Fourth && git push && git commit --amend --no-edit",
        "git commit -am Fourth && git push && git reset --soft HEAD~1",
        "git commit -am Fourth && git push && git rebase -i HEAD~1",
        "git push && git commit -am Fourth && git reset --soft HEAD~2",
        "git push && git reset --soft HEAD~1",
        "git push && git rebase -i HEAD~1",
        "git switch -c next && git push -u origin next && git commit --amend --no-edit",
    ] {
        let Advice { reason, instead } = clone.refused(command);
        assert!(reason.contains("same call pushes"), "{command}: {reason}");
        assert!(instead.contains("push once"), "{command}: {instead}");
    }
    for command in [
        "git push --dry-run && git commit --amend --no-edit",
        "git push origin main && git commit --amend --no-edit",
        "git push && git commit -am Fourth && git commit --amend --no-edit",
        "git push && git commit -am Fourth && git reset --soft HEAD~1",
        "git push && git reset --hard origin/topic",
        "git push && git pull --rebase",
        "git push && git rebase",
        "git commit -am Fourth && git push && git pull --rebase origin topic",
    ] {
        clone.passes(command);
    }
    clone.git(&["checkout", "-q", "main"]);
    let after_a_switch = "git switch topic && git push && git commit --amend --no-edit";
    clone.refused(after_a_switch);
    clone.refused("git switch topic && git push && git rebase origin/main");
}

#[test]
fn a_push_that_sets_the_upstream_moves_what_a_plain_rebase_starts_from() {
    let clone = Clone::on_a_new_branch();
    clone.passes("git rebase");
    clone.passes("git push origin new && git rebase");
    clone.git(&["branch", "-q", "-u", "origin/main"]);
    clone.passes("git push -u origin new && git pull --rebase");
    clone.passes("git push -u origin new && git rebase");
    clone.refused("git push origin new && git pull --rebase");
}

#[test]
fn commits_the_call_makes_are_counted_off_before_the_pushed_ones() {
    let clone = Clone::on_a_pushed_branch();
    for command in [
        "git commit -am wip && git reset --soft HEAD~3",
        "git commit -am wip && git reset --soft topic~3",
        "git commit -am wip && git rebase -i HEAD~3",
        "git commit -am wip && git commit -am more && git reset HEAD~3",
        "git commit -am wip && git commit --amend --no-edit && git reset HEAD~2",
    ] {
        clone.refused(command);
    }
    let squash = "git commit -am wip && git reset --soft HEAD~3";
    let instead = clone.refused(squash).instead;
    let revert = "`git revert --no-edit 'HEAD~2..HEAD'`";
    assert!(instead.contains(revert), "{instead}");
    for command in [
        "git commit -am wip && git commit -am more && git reset --soft HEAD~2",
        "git commit -am wip && git rebase -i HEAD~1",
        "git merge main && git reset --hard HEAD~1",
        "git cherry-pick main && git rebase -i HEAD~1",
    ] {
        clone.passes(command);
    }
    clone.git(&["checkout", "-q", "main"]);
    clone.refused("git switch topic && git commit -am wip && git reset --soft HEAD~3");
    clone.passes("git switch topic && git commit -am wip && git reset --soft HEAD~1");
}

#[test]
fn a_pattern_that_cannot_be_read_is_a_fault_of_the_guard() {
    struct Broken;
    impl OwnHistory for Broken {
        const REWRITTEN_BRANCHES: &'static [&'static str] = &["patches/[a"];
        const SQUASHES: bool = false;
    }
    assert_eq!(wf::guard::faults(&[guard()]), [""; 0]);
    let faults = wf::guard::faults(&[guard_for::<Broken>()]).join("\n");
    assert!(faults.contains("patches/[a"), "{faults}");
}
