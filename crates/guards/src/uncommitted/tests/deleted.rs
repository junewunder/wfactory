use super::*;
use crate::kept::{Branch, restore_branches};

impl Fixture {
    fn commits_on(&self, branch: &str, from: &str, files: &[&str]) -> String {
        self.git(&["switch", "-q", "-c", branch, from]);
        for file in files {
            self.commits("a", file);
        }
        let tip = self.tip(branch);
        self.git(&["switch", "-q", "main"]);
        tip
    }

    fn commits(&self, name: &str, file: &str) {
        self.write_in(name, file, file.as_bytes());
        self.git_in(name, &["add", "-A"]);
        self.git_in(name, &["commit", "-q", "-m", file]);
    }

    fn tip(&self, revision: &str) -> String {
        self.tip_in("a", revision)
    }

    fn tip_in(&self, name: &str, revision: &str) -> String {
        let tip = self.git_in(name, &["rev-parse", revision]);
        tip.trim().to_owned()
    }

    fn tree(&self, name: &str, at: &[&str]) {
        let path = self.top(name).display().to_string();
        self.git(&[&["worktree", "add", "-q"], at, &[&path, "HEAD"]].concat());
    }

    fn with_a_remote() -> Fixture {
        static MADE: MadeOnce = MadeOnce::new();
        Fixture::copy_of(&MADE, |fixture| {
            fixture.commits_first();
            fixture.pushes_x_to_a_remote();
        })
    }

    fn pushes_x_to_a_remote(&self) {
        let fixture = self;
        let far = fixture.top("far").display().to_string();
        fixture.git(&["init", "-q", "--bare", &far]);
        fixture.git(&["remote", "add", "origin", &far]);
        fixture.commits_on("x", "main", &["one"]);
        fixture.git(&["push", "-q", "origin", "main", "x"]);
    }

    #[track_caller]
    fn would_keep(&self, command: &str) -> (usize, Vec<String>) {
        let losses = self.loses(command);
        assert_eq!(losses.not_judged, [], "{command}");
        let mut kept = losses.deleted.into_iter().filter_map(|found| found.commits);
        let (Some(commits), None) = (kept.next(), kept.next()) else {
            panic!("{command} loses no commits, or those of two repositories");
        };
        let names = commits.branches.into_iter().map(|kept| kept.name);
        (commits.count, names.collect())
    }

    #[track_caller]
    fn would_make_again_with(&self, command: &str) -> String {
        let losses = self.loses(command);
        let mut trees = losses
            .in_checkouts
            .into_values()
            .filter_map(|here| here.with_its_tree);
        let (Some(tree), None) = (trees.next(), trees.next()) else {
            panic!("{command} takes no work tree, or two");
        };
        tree.made_again_with
    }

    fn only_copy(&self) -> kept::Copy {
        let mut copies = self.copies("a");
        assert_eq!(copies.len(), 1, "{copies:?}");
        copies.remove(0)
    }

    fn branches_again(&self) -> Vec<Branch> {
        self.git(&["reflog", "expire", "--expire=now", "--all"]);
        self.git(&["gc", "-q", "--prune=now"]);
        restore_branches(&self.top("a"), &self.only_copy()).unwrap()
    }

    fn runs_what_it_was_told(&self, told: &str) {
        let (_, command) = told.split_once("run: ").unwrap();
        let (makes_the_tree, _) = command.split_once(" && ").unwrap();
        let ran = Command::new("sh")
            .args(["-c", makes_the_tree])
            .output()
            .unwrap();
        assert!(ran.status.success(), "{makes_the_tree}: {ran:?}");
    }
}

fn branch(name: &str, commit: &str) -> Branch {
    Branch {
        name: name.to_owned(),
        commit: commit.to_owned(),
    }
}

#[test]
fn two_commits_only_a_deleted_branch_holds_come_back_as_a_branch() {
    let fixture = Fixture::new();
    let tip = fixture.commits_on("x", "main", &["one", "two"]);
    let told = fixture.told("git branch -D x");
    assert!(told.contains("kept 2 commits of x "), "{told}");
    assert!(!told.contains("judged by content"), "{told}");
    fixture.git(&["branch", "-q", "-D", "x"]);
    let id = &fixture.only_copy().id;
    assert!(told.contains(&format!("kept restore {id} --checkout")));
    assert_eq!(fixture.branches_again(), [branch("x", &tip)]);
    assert_eq!(fixture.tip("x"), tip);
    assert_eq!(fixture.git(&["rev-list", "--count", "main..x"]), "2\n");
    assert_eq!(fixture.status(), "");
}

#[test]
fn a_branch_comes_back_under_a_free_name() {
    let fixture = Fixture::new();
    let tip = fixture.commits_on("topic/x", "main", &["one"]);
    fixture.told("git branch -D topic/x");
    assert_eq!(fixture.branches_again(), [branch("topic/x", &tip)]);
    fixture.git(&["branch", "-q", "-f", "topic/x", "main"]);
    for _ in 0..2 {
        assert_eq!(fixture.branches_again(), [branch("topic/x-2", &tip)]);
    }
    fixture.git(&["branch", "-q", "-D", "topic/x", "topic/x-2"]);
    fixture.git(&["branch", "topic"]);
    assert_eq!(fixture.branches_again(), [branch("topic-x", &tip)]);
    fixture.git(&["branch", "-q", "-D", "topic", "topic-x"]);
    fixture.git(&["branch", "topic/x/y"]);
    assert_eq!(fixture.branches_again(), [branch("topic/x-2", &tip)]);
}

#[test]
fn a_squash_merged_branch_is_kept_and_its_changes_are_told_to_be_on_the_default_branch() {
    let fixture = Fixture::new();
    fixture.commits_on("x", "main", &["one", "two"]);
    fixture.commits_on("open", "main", &["three"]);
    fixture.git(&["merge", "-q", "--squash", "x"]);
    fixture.git(&["commit", "-q", "-m", "squashed"]);
    let squashed = fixture.tip("main");
    let told = fixture.told("git branch -D x open");
    assert!(told.contains("kept 3 commits of open, x "), "{told}");
    assert!(
        told.contains("The changes of x are already on main, judged by content."),
        "{told}"
    );
    fixture.write("one", b"changed since");
    fixture.git(&["commit", "-q", "-a", "-m", "later"]);
    let told = fixture.told("git branch -D x");
    let went = format!("The changes of x went into main with {}", &squashed[..9]);
    assert!(told.contains(&went), "{told}");
}

#[test]
fn branches_deleted_together_hold_no_commit_for_each_other() {
    let fixture = Fixture::new();
    let a = fixture.commits_on("a", "main", &["one"]);
    let b = fixture.commits_on("b", "a", &["two"]);
    assert_eq!(fixture.asks("git branch -D a"), None);
    let told = fixture.told("git branch -D a b");
    assert!(told.contains("kept 2 commits of a, b "), "{told}");
    fixture.git(&["branch", "-q", "-D", "a", "b"]);
    assert_eq!(fixture.branches_again(), [branch("a", &a), branch("b", &b)]);
}

#[test]
fn branches_deleted_by_calls_in_one_line_or_a_loop_hold_no_commit_for_each_other() {
    let fixture = Fixture::new();
    fixture.commits_on("a", "main", &["one"]);
    fixture.commits_on("b", "a", &["two"]);
    let both = (2, vec![String::from("a"), String::from("b")]);
    for command in [
        "git branch -D a && git branch -D b",
        "for x in a b; do git branch -D $x; done",
        "for x in $(git branch); do git branch -D \"$x\"; done",
        "git branch | grep -v main | xargs git branch -D",
        "git update-ref -d refs/heads/a; git update-ref -d refs/heads/b",
    ] {
        assert_eq!(fixture.would_keep(command), both, "{command}");
    }
    fixture.git(&["tag", "-a", "-m", "v1", "v1", "b"]);
    let command = "git tag -d v1; git branch -D $BRANCHES";
    assert_eq!(fixture.would_keep(command), both);
    let told = fixture.told(command);
    assert!(told.contains("kept 2 commits of a, b "), "{told}");
    assert_eq!(fixture.only_copy().before.branches.len(), 2);
}

#[test]
fn a_loop_of_a_script_the_call_runs_names_the_branches_it_deletes() {
    let fixture = Fixture::new();
    let tips = ["x", "y"].map(|name| fixture.commits_on(name, "main", &[name]));
    let script = "for b in x y; do git branch -D $b; done";
    let call = Call {
        command: String::from("bash clean.sh"),
        goes_into_a_script: true,
        ..fixture.call(script)
    };
    let judged = Call {
        only_judges: true,
        ..fixture.call(script)
    };
    assert_eq!(judged.answer().unwrap(), None);
    assert_eq!(fixture.copies("a"), []);
    call.answer().unwrap().unwrap();
    let kept = fixture.only_copy();
    assert_eq!(kept.before.command, "bash clean.sh");
    let [x, y] = tips;
    assert_eq!(kept.before.branches, [branch("x", &x), branch("y", &y)]);
}

#[test]
fn a_branch_whose_commits_another_ref_holds_is_deleted_with_nothing_said() {
    let fixture = Fixture::with_a_remote();
    fixture.commits_on("tagged", "main", &["two"]);
    fixture.git(&["tag", "-a", "-m", "v1", "v1", "tagged"]);
    fixture.commits_on("unmerged", "main", &["three"]);
    fixture.git(&["branch", "same"]);
    for command in [
        "git branch -D x",
        "git push origin --delete x",
        "git branch -D tagged same",
        "git branch -d unmerged",
        "git branch --merged | xargs git branch -d",
        "git branch --sort -committerdate",
        "git branch -D never-made",
        "git tag -d v1",
        "git push --dry-run origin :x",
    ] {
        fixture.passes(command);
    }
    assert_eq!(fixture.copies("a"), []);
}

#[test]
fn a_branch_deleted_here_and_on_its_remote_is_kept_once() {
    let fixture = Fixture::with_a_remote();
    for command in [
        "git branch -D x && git push origin --delete x",
        "git push origin :x; git branch -D x",
        "git branch -D x; git branch -dr origin/x",
    ] {
        let once = (1, vec![String::from("x")]);
        assert_eq!(fixture.would_keep(command), once, "{command}");
    }
    let tip = fixture.tip("x");
    let told = fixture.told("git branch -D x && git push origin --delete x");
    assert!(told.contains("kept 1 commit of x "), "{told}");
    assert_eq!(fixture.branches_again(), [branch("x", &tip)]);
    fixture.git(&["branch", "-q", "-D", "x"]);
    let (_, names) = fixture.would_keep("git push origin --delete x");
    assert_eq!(names, ["x"]);
}

#[test]
fn a_remote_branch_never_fetched_is_told_not_to_be_known() {
    let fixture = Fixture::with_a_remote();
    let told = fixture.told("git push origin --delete unseen");
    assert!(told.contains("no commit of unseen was fetched"), "{told}");
    assert_eq!(fixture.copies("a"), []);
}

#[test]
fn a_dirty_detached_work_tree_comes_back_with_its_commits_and_files() {
    let fixture = Fixture::new();
    fixture.tree("w", &["--detach"]);
    fixture.commits("w", "one");
    let tip = fixture.tip_in("w", "HEAD");
    fixture.write_in("w", "both", b"changed");
    fixture.write_in("w", "loose", RAW);
    fixture.write_in("w", "out/build", b"output");
    fixture.write_in("w", "staged", b"staged");
    fixture.git_in("w", &["add", "staged"]);
    let status = ["status", "--porcelain", "--untracked-files=all"];
    let before = fixture.git_in("w", &status);

    let told = fixture.told("git worktree remove --force ../w");
    assert!(
        told.contains("copied 3 uncommitted files and kept 1 commit found nowhere else"),
        "{told}"
    );
    assert!(told.contains("Not in the copy: out/ (ignored)."), "{told}");
    fixture.git(&["worktree", "remove", "--force", "../w"]);
    assert_eq!(fixture.branches_again(), [branch("w", &tip)]);
    let copy = fixture.only_copy();
    let files = ["both", "loose", "staged"].map(PathBuf::from);
    assert_eq!(copy.files, files);

    fixture.runs_what_it_was_told(&told);
    restore(&fixture.top("w"), &copy, &[]).unwrap();
    assert_eq!(fixture.tip_in("w", "HEAD"), tip);
    assert_eq!(fixture.git_in("w", &status), before);
    assert_eq!(std::fs::read(fixture.top("w").join("loose")).unwrap(), RAW);
    assert!(!fixture.top("w").join("out").exists());
}

#[test]
fn a_work_tree_is_found_however_the_call_names_it() {
    let fixture = Fixture::beside_another();
    fixture.tree("w", &["-b", "topic"]);
    fixture.write_in("w", "loose", b"loose");
    let plainly = "git worktree remove --force ../w";
    let made_again_with = fixture.would_make_again_with(plainly);
    for command in [
        "git worktree remove -f w",
        "git worktree remove --force ROOTw/",
        "git -C ../b/../a worktree remove ../w --force",
        "cd ../w && git worktree remove --force .",
        "for t in b w; do git worktree remove --force \"../${t}\"; done",
    ] {
        let command = command.replace("ROOT", &fixture.top("").display().to_string());
        assert_eq!(
            fixture.would_copy(&command),
            files("w", &["loose"]),
            "{command}"
        );
        let again = fixture.would_make_again_with(&command);
        assert_eq!(again, made_again_with, "{command}");
    }
    let told = fixture.told(plainly);
    assert!(told.contains("copied 1 uncommitted file in"), "{told}");
    fixture.git(&["worktree", "remove", "--force", "../w"]);
    fixture.runs_what_it_was_told(&told);
    let on = fixture.git_in("w", &["branch", "--show-current"]);
    assert_eq!(on, "topic\n");
}

#[test]
fn a_work_tree_whose_path_holds_lines_of_gits_list_keeps_its_files_and_commits() {
    for name in [
        "parent\nbare\nmore/topic",
        "parent\nHEAD deadbeef\nmore/topic",
    ] {
        let fixture = Fixture::new();
        fixture.tree(name, &["--detach"]);
        fixture.commits(name, "one");
        let tip = fixture.tip_in(name, "HEAD");
        fixture.write_in(name, "loose", b"loose");
        let command = "git worktree remove --force topic";
        assert_eq!(fixture.would_copy(command), files(name, &["loose"]));
        let told = fixture.asks(command).unwrap().advice.reason;
        assert!(told.contains("kept 1 commit found nowhere else"), "{told}");
        fixture.git(&["worktree", "remove", "--force", "topic"]);
        assert!(!fixture.top(name).exists());
        assert_eq!(fixture.only_copy().files, [PathBuf::from("loose")]);
        assert_eq!(fixture.branches_again(), [branch("topic", &tip)]);
    }
}

#[test]
fn a_work_tree_removed_while_gits_list_can_be_read_in_two_ways_is_told_to_be_in_no_copy() {
    let fixture = Fixture::new();
    fixture.tree("parent\nbare\n\nworktree /topic", &["--detach"]);
    let told = fixture.told("git worktree remove --force topic");
    assert!(
        told.contains("wf made no copy") && told.contains("can be read in two ways"),
        "{told}"
    );
}

#[test]
fn a_work_tree_and_its_branch_removed_together_keep_the_commits_once() {
    let fixture = Fixture::new();
    fixture.tree("w", &["-b", "topic"]);
    fixture.commits("w", "one");
    let tip = fixture.tip("topic");
    assert_eq!(fixture.asks("git worktree remove --force ../w"), None);
    fixture.told("git worktree remove --force ../w && git branch -D topic");
    let copy = fixture.only_copy();
    assert_eq!(copy.before.branches, [branch("topic", &tip)]);
    fixture.write_in("w", "loose", b"loose");
    let told = fixture.told("git worktree remove --force ../w && git branch -D topic");
    assert_eq!(told.matches("kept 1 commit").count(), 1, "{told}");
    assert!(told.contains("copied 1 uncommitted file in"), "{told}");
}

#[test]
fn a_work_tree_with_only_ignored_files_is_removed_with_nothing_said() {
    let fixture = Fixture::new();
    fixture.tree("w", &["--detach"]);
    fixture.write_in("w", "out/build", b"output");
    assert_eq!(fixture.asks("git worktree remove --force ../w"), None);
    fixture.write_in("w", "loose", b"loose");
    assert_eq!(fixture.asks("git worktree remove ../w"), None);
    assert_eq!(fixture.asks("git worktree remove --force ../a"), None);
    assert_eq!(fixture.copies("a"), []);
}

#[test]
fn a_work_tree_the_text_does_not_name_has_its_commits_kept_and_its_files_told_of() {
    let fixture = Fixture::new();
    let command = "git worktree remove --force $TREE";
    assert_eq!(fixture.asks(command), None);
    fixture.tree("w", &["--detach"]);
    fixture.commits("w", "one");
    let told = fixture.told(command);
    assert!(told.contains("kept 1 commit of w "), "{told}");
    assert!(told.contains("does not say which work trees"), "{told}");
}

#[test]
fn a_remote_branch_the_text_does_not_name_is_told_of() {
    let fixture = Fixture::with_a_remote();
    let told = fixture.told("cat gone | xargs -I{} git push origin --delete {}");
    assert!(told.contains("does not say which remote"), "{told}");
}

#[test]
fn a_large_untracked_file_in_a_removed_work_tree_is_refused() {
    let fixture = Fixture::new();
    fixture.tree("w", &["--detach"]);
    fixture.commits("w", "one");
    let large = std::fs::File::create(fixture.top("w").join("large.bin")).unwrap();
    large.set_len(MOST_UNTRACKED_BYTES + 1).unwrap();
    let refused = fixture.asks("git worktree remove --force ../w").unwrap();
    assert_eq!(refused.answer, Answer::Refuse);
    assert_eq!(fixture.copies("a"), []);
}

#[test]
fn a_branch_of_a_bare_repository_is_kept_too() {
    let fixture = Fixture::new();
    let tip = fixture.commits_on("x", "main", &["one"]);
    let far = fixture.top("far").display().to_string();
    fixture.git(&["clone", "-q", "--bare", ".", &far]);
    fixture.told("git -C ../far branch -D x");
    fixture.git_in("far", &["branch", "-q", "-D", "x"]);
    let copies = fixture.copies("far");
    let made = restore_branches(&fixture.top("far"), &copies[0]).unwrap();
    assert_eq!(made, [branch("x", &tip)]);
}

#[test]
fn a_repository_that_is_all_a_removed_work_tree_holds_is_copied_and_its_git_folder_named() {
    let fixture = Fixture::new();
    fixture.tree("w", &["--detach"]);
    fixture.write_in("w", "inner/deep/file", RAW);
    fixture.write_in("w", "inner/run.log", b"ignored");
    fixture.git_in("w", &["init", "-q", "inner"]);
    let told = fixture.told("git worktree remove --force ../w");
    assert!(told.contains("copied 1 uncommitted file in"), "{told}");
    assert!(told.contains("Not in the copy: inner/.git/"), "{told}");
    let copy = fixture.only_copy();
    assert_eq!(copy.files, [Path::new("inner/deep/file")]);
    fixture.git(&["worktree", "remove", "--force", "../w"]);
    fixture.runs_what_it_was_told(&told);
    restore(&fixture.top("w"), &copy, &[]).unwrap();
    let file = fixture.top("w").join("inner/deep/file");
    assert_eq!(std::fs::read(file).unwrap(), RAW);
}

#[test]
fn a_repository_with_no_file_checked_out_is_told_to_be_in_no_copy() {
    let fixture = Fixture::new();
    fixture.tree("w", &["--detach"]);
    let inner = fixture.top("w").join("inner").display().to_string();
    fixture.git(&["clone", "-q", "--no-checkout", ".", &inner]);
    let told = fixture.told("git worktree remove --force ../w");
    assert!(told.contains("it deletes inner/.git/."), "{told}");
    assert_eq!(fixture.copies("a"), []);
}

#[test]
fn a_branch_deleted_by_a_symbolic_name_is_kept() {
    let fixture = Fixture::new();
    let tip = fixture.commits_on("x", "main", &["one", "two"]);
    fixture.git(&["switch", "-q", "x"]);
    assert_eq!(fixture.asks("git update-ref --no-deref -d HEAD"), None);
    let told = fixture.told("git update-ref -d HEAD");
    assert!(told.contains("kept 2 commits of x "), "{told}");
    fixture.git(&["update-ref", "-d", "HEAD"]);
    assert_eq!(fixture.branches_again(), [branch("x", &tip)]);
}

#[test]
fn head_and_the_branch_before_are_those_the_same_call_switched_to() {
    let fixture = Fixture::new();
    fixture.commits_on("x", "main", &["one"]);
    fixture.commits_on("y", "main", &["two"]);
    for command in [
        "git switch x && git update-ref -d HEAD",
        "git switch x && git switch main && git branch -D @{-1}",
        "git checkout x; git checkout -; git branch -D @{-1}",
    ] {
        let of_x = (1, vec![String::from("x")]);
        assert_eq!(fixture.would_keep(command), of_x, "{command}");
    }
}

#[test]
fn head_of_another_work_tree_is_the_branch_checked_out_there() {
    let fixture = Fixture::new();
    fixture.tree("w", &["-b", "topic"]);
    fixture.commits("w", "one");
    let told = fixture.told("git -C ../w update-ref -d HEAD");
    assert!(told.contains("kept 1 commit of topic "), "{told}");
}

#[test]
fn what_a_call_commits_and_then_deletes_with_its_branch_is_copied_first() {
    let fixture = Fixture::dirty();
    for command in [
        "git switch -c tmp && git commit -am wip && git switch main && git branch -D tmp",
        "git checkout -qb tmp; git commit -qam wip; git checkout -; git branch -D tmp",
        "git switch --create=tmp && git commit -am \"$WHY\" && git switch - && git branch -D @{-1}",
        "git branch tmp && git switch tmp && git add -A && git commit -m wip && git switch main && git branch -D tmp",
        "git switch -c tmp && git commit -am wip && git switch main && git branch | grep tmp | xargs git branch -D",
        "git switch -c \"$b\" && git commit -am wip && git switch main && git branch -D \"$b\"",
        "git switch -c old && git commit -am wip && git branch -m tmp && git switch main && git branch -D tmp",
        "git switch -c tmp && git commit -am wip && git switch main && git update-ref -d refs/heads/tmp",
        "git switch -c tmp && git commit -am wip && git update-ref -d HEAD",
        "for i in 1 2; do git branch -D tmp; git switch -c tmp; git commit -am wip; git switch main; done",
        "git switch -c tmp && git commit -am wip && git branch two && git switch main && git branch -D tmp two",
    ] {
        let copied = fixture.would_copy(command);
        assert_eq!(copied, files("a", &LEFT_DIRTY), "{command}");
    }
}

#[test]
fn a_commit_deleted_by_the_call_that_made_it_can_be_taken_back() {
    let fixture = Fixture::dirty();
    let (before, unstaged) = (fixture.status(), fixture.read("unstaged"));
    fixture.told("git switch -c tmp && git commit -am wip && git switch main && git branch -D tmp");
    fixture.git(&["switch", "-q", "-c", "tmp"]);
    fixture.git(&["commit", "-q", "-am", "wip"]);
    fixture.git(&["switch", "-q", "main"]);
    fixture.git(&["branch", "-q", "-D", "tmp"]);
    assert_eq!(fixture.status(), "");
    fixture.restores(&[]).unwrap();
    assert_eq!(fixture.status(), before);
    assert_eq!(fixture.read("unstaged"), unstaged);
}

#[test]
fn a_commit_on_a_branch_the_call_does_not_delete_is_passed_over_in_silence() {
    let fixture = Fixture::with_a_remote();
    fixture.git(&["branch", "old"]);
    fixture.tree("w", &["--detach"]);
    fixture.write("unstaged", RAW);
    for command in [
        "git switch -c keep && git commit -am wip && git branch -D old",
        "git commit -am wip && git branch -D old",
        "git commit -am wip && git branch | grep old | xargs git branch -D",
        "git switch -c tmp && git branch -D old && git commit -am wip",
        "git switch -c tmp && git commit -am wip && git switch main && git branch -d tmp",
        "git switch -c tmp && git commit -am wip && git branch keep && git switch main && git branch -D tmp",
        "git switch -c tmp && git switch main && git commit -am wip && git branch -D tmp",
        "git switch -c tmp && git commit --dry-run -a && git switch main && git branch -D tmp",
        "git commit -am wip && git push origin --delete main",
        "git commit -am wip && git worktree remove ../w",
        "git commit -am wip && git branch -D old && for i in 1 2; do echo $i; done",
    ] {
        fixture.passes(command);
    }
    fixture.git(&["add", "unstaged"]);
    fixture.passes(
        "git checkout -b tmp && git checkout main && git checkout both && git commit -m wip && git branch -D tmp",
    );
    assert_eq!(fixture.copies("a"), []);
}

#[test]
fn a_commit_made_first_in_a_work_tree_with_no_branch_is_copied_before_the_tree_goes() {
    let fixture = Fixture::new();
    fixture.tree("w", &["--detach"]);
    fixture.write_in("w", "both", RAW);
    let commits = "git -C ../w commit -am wip && git worktree remove ../w";
    let made_again_with = fixture.would_make_again_with(commits);
    for command in [
        commits,
        "cd ../w && git add -A && git commit -m wip && cd ../a && git worktree remove ../w",
        "git -C ../w commit -am wip; git worktree remove $TREE",
    ] {
        let copied = fixture.would_copy(command);
        assert_eq!(copied, files("w", &["both"]), "{command}");
        let again = fixture.would_make_again_with(command);
        assert_eq!(again, made_again_with, "{command}");
    }
    let told = fixture.told(commits);
    assert!(told.contains("copied 1 uncommitted file in"), "{told}");
    let copy = fixture.only_copy();
    assert_eq!(copy.files, [Path::new("both")]);
    fixture.git(&["worktree", "remove", "--force", "../w"]);
    fixture.runs_what_it_was_told(&told);
    restore(&fixture.top("w"), &copy, &[]).unwrap();
    let both = std::fs::read(fixture.top("w").join("both")).unwrap();
    assert_eq!(both, RAW);
}

#[test]
fn a_commit_on_the_branch_of_a_removed_work_tree_is_copied_only_if_the_branch_goes_too() {
    let fixture = Fixture::new();
    fixture.tree("w", &["-b", "topic"]);
    fixture.write_in("w", "both", RAW);
    let commits = "git -C ../w commit -am wip && git worktree remove ../w";
    assert_eq!(fixture.asks(commits), None);
    let told = fixture.told(&format!("{commits} && git branch -D topic"));
    assert!(told.contains("worktree add"), "{told}");
    assert_eq!(fixture.only_copy().files, [Path::new("both")]);
}

#[test]
fn a_deleted_commit_of_files_the_call_writes_itself_is_told_to_be_in_no_copy() {
    let fixture = Fixture::new();
    for command in [
        "git switch -c tmp && echo a > new && git add new && git commit -m wip && git switch main && git branch -D tmp",
        "git worktree add --detach ../new && git -C ../new commit -m wip && git branch -D tmp",
    ] {
        let told = fixture.told(command);
        assert!(
            told.contains("it also deletes a commit it makes first"),
            "{command}: {told}"
        );
    }
    assert_eq!(fixture.copies("a"), []);
}

fn with_a_submodule_in_a_work_tree() -> Fixture {
    let fixture = Fixture::beside_another();
    let from = fixture.top("b").display().to_string();
    let may_clone = ["-c", "protocol.file.allow=always", "submodule", "-q"];
    fixture.git(&[&may_clone[..], &["add", &from, "sub"]].concat());
    fixture.git(&["commit", "-q", "-m", "sub"]);
    fixture.tree("w", &["--detach"]);
    fixture.git_in("w", &[&may_clone[..], &["update", "--init"]].concat());
    fixture.git_in("w/sub", &["config", "user.name", "test"]);
    fixture.git_in("w/sub", &["config", "user.email", "test@localhost"]);
    fixture
}

#[test]
fn an_empty_git_folder_does_not_report_the_parent_work_as_the_submodules() {
    let fixture = with_a_submodule_in_a_work_tree();
    let git = fixture.top("w").join("sub/.git");
    std::fs::remove_file(&git).unwrap();
    std::fs::create_dir(git).unwrap();
    let told = fixture.told("git worktree remove --force ../w");
    assert!(
        told.contains("sub (a submodule that git cannot read)"),
        "{told}"
    );
}

#[test]
fn work_only_a_submodule_of_a_removed_work_tree_holds_is_told_to_be_in_no_copy() {
    let fixture = with_a_submodule_in_a_work_tree();
    let command = "git worktree remove --force ../w";
    assert_eq!(fixture.asks(command), None);
    fixture.write_in("w", "sub/both", b"changed");
    let told = fixture.told(command);
    assert!(
        told.contains("it deletes sub (a submodule with uncommitted changes)."),
        "{told}"
    );
    fixture.git_in("w/sub", &["commit", "-q", "-am", "only here"]);
    let told = fixture.told(command);
    assert!(
        told.contains("sub (a submodule with 1 commit on no remote-tracking branch)"),
        "{told}"
    );
    assert_eq!(fixture.copies("a"), []);
    fixture.write_in("w", "sub/loose", b"loose");
    fixture.write_in("w", "loose", b"loose");
    let told = fixture.told(command);
    assert!(
        told.contains("Not in the copy: sub (a submodule with uncommitted changes and with 1 commit on no remote-tracking branch)."),
        "{told}"
    );
    assert_eq!(fixture.only_copy().files, [Path::new("loose")]);
}
