use std::path::PathBuf;
use std::process::Command;

use wf::report::shell::everything_ran_from;

use super::*;

struct Clone {
    folder: tempfile::TempDir,
}

impl Clone {
    fn on_a_pushed_branch() -> Clone {
        let clone = Clone {
            folder: tempfile::tempdir().unwrap(),
        };
        clone.git_in(".", &["init", "-q", "--bare", "-b", "main", "remote"]);
        clone.git_in(".", &["init", "-q", "-b", "main", "mine"]);
        for (key, value) in [
            ("user.name", "Ada"),
            ("user.email", "test@localhost"),
            ("commit.gpgSign", "false"),
            ("pull.rebase", "false"),
        ] {
            clone.git(&["config", key, value]);
        }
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
        clone
    }

    fn on_a_new_branch() -> Clone {
        let clone = Clone::on_a_pushed_branch();
        let from = "origin/main~1";
        clone.git(&["checkout", "-q", "--no-track", "-b", "new", from]);
        clone.commit("One");
        clone.commit("Two");
        clone.commit("Three");
        clone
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
        let folder = self.at("mine");
        let calls = everything_ran_from(command, &folder);
        let here: Vec<_> = calls.iter().filter(|found| is_here(found)).collect();
        judged(&here, calls.len(), &folder, custom).unwrap()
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
    let edits = "sequence.editor=sed -i s/^pick/edit/";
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
