use std::process::Command;

use test_services::MadeOnce;

use super::*;
use crate::git::answers::Answers;
use crate::git::{MadeFolder, write_settings};

const LETTERS: &str = "Ab3dE5gH7jK9mN1pQ3sT5vW7xY9zB1cD3fG5";
const MADE_UP: &str = concat!("gh", "p_Zz9yX8wV7uT6sR5qP4oN3mL2kJ1iH0gF9eD8");

struct Known;

impl TestValues for Known {
    const KNOWN: &'static [&'static str] = &[MADE_UP];
}

struct World {
    dir: MadeFolder,
    answers: Answers,
}

fn token() -> String {
    format!("ghp_{LETTERS}")
}

fn shows_nothing_of(secret: &str, text: &str) {
    for start in 0..=secret.len() - 8 {
        let run = &secret[start..start + 8];
        assert!(!text.contains(run), "{run} is in {text}");
    }
}

impl World {
    fn at(dir: MadeFolder) -> World {
        World {
            dir,
            answers: Answers::default(),
        }
    }

    fn new() -> World {
        static MADE: MadeOnce = MadeOnce::new();
        World::at(MadeFolder::copy_of(&MADE, |dir| {
            World::at(dir).pushes_a_first_commit();
        }))
    }

    fn pushes_a_first_commit(&self) {
        let world = self;
        world.git_in(".", &["init", "-q", "--bare", "-b", "main", "remote"]);
        world.git_in(".", &["init", "-q", "-b", "main", "a"]);
        write_settings(
            &world.dir.path().join("a"),
            &[
                ("user.name", "Ada"),
                ("user.email", "a@example.com"),
                ("commit.gpgSign", "false"),
                ("core.excludesFile", "/dev/null"),
            ],
        );
        world.write("tracked", "one\ntwo\n");
        world.write(".gitignore", "ignored\n");
        world.commits("first");
        world.git(&["remote", "add", "origin", "../remote"]);
        world.git(&["push", "-q", "-u", "origin", "main"]);
    }

    fn folder(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("a")
    }

    fn git_in(&self, folder: &str, args: &[&str]) -> String {
        let mut command = Command::new("git");
        for variable in proof::POINTS_GIT_ELSEWHERE {
            command.env_remove(variable);
        }
        let output = command
            .args(args)
            .current_dir(self.dir.path().join(folder))
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_in("a", args)
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.folder().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn commits(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn call(&self, command: &str) -> Call {
        Call::in_folder(command, &self.folder())
    }

    fn finds(&self, command: &str) -> Option<Found> {
        self.answers
            .handed_in_while_nothing_changes_in(self.dir.path(), || {
                looked(&self.call(command), &[]).unwrap()
            })
    }

    #[track_caller]
    fn refuses(&self, command: &str) -> String {
        let found = self
            .finds(command)
            .unwrap_or_else(|| panic!("passes: {command}"));
        assert_eq!(found.answer, Answer::Refuse, "{command}: {found:?}");
        let told = format!("{} {}", found.advice.reason, found.advice.instead);
        shows_nothing_of(&token(), &told);
        told
    }

    #[track_caller]
    fn passes(&self, command: &str) {
        assert_eq!(self.finds(command), None, "{command}");
    }

    #[track_caller]
    fn is_not_fully_read(&self, command: &str) -> String {
        let found = self
            .finds(command)
            .unwrap_or_else(|| panic!("passes: {command}"));
        assert_eq!(found.answer, Answer::Warn, "{command}: {found:?}");
        found.advice.reason
    }
}

#[test]
fn a_token_in_a_staged_file_is_refused_with_its_file_line_and_kind() {
    let world = World::new();
    world.write("src/a.rs", &format!("one\ntwo\nlet a = \"{}\";\n", token()));
    world.git(&["add", "src/a.rs"]);
    let told = world.refuses("git commit -m x");
    assert!(told.contains("a token in src/a.rs, line 3."), "{told}");
    assert!(told.contains("replace the key"), "{told}");
    world.refuses("cd src && git commit -m x");
    world.passes("git commit --dry-run");
    world.passes("git commit -m x -- tracked");
    world.git(&["rm", "-q", "--cached", "src/a.rs"]);
    world.passes("git commit -m x");
}

#[test]
fn only_what_the_commit_takes_in_is_read() {
    let world = World::new();
    world.write("tracked", &format!("one\n{}\ntwo\n", token()));
    world.write("other", "fine\n");
    world.git(&["add", "other"]);
    world.passes("git commit -m x");
    for takes_it in [
        "git commit -am x",
        "git commit -m x tracked",
        "git add tracked && git commit -m x",
        "git add -A; git commit -m x",
    ] {
        let told = world.refuses(takes_it);
        assert!(told.contains("in tracked, line 2."), "{told}");
    }
    world.git(&["add", "tracked"]);
    world.passes("git restore --staged tracked && git commit -m x");
    world.passes("git reset -q tracked && git commit -m x");
    world.write("tracked", "one\nclean\ntwo\n");
    world.refuses("git commit -m x");
    world.passes("git add tracked && git commit -m x");
    world.passes("git commit -am x");
}

#[test]
fn a_new_file_that_the_same_call_stages_or_writes_is_read() {
    let world = World::new();
    world.write("new", &format!("one\n{}\n", token()));
    let told = world.refuses("git add . && git commit -m x");
    assert!(told.contains("in new, line 2."), "{told}");
    world.passes("git add tracked && git commit -m x");
    std::fs::remove_file(world.folder().join("new")).unwrap();
    let writes = format!("cat > late <<'EOF'\n{}\nEOF\n", token());
    let told = world.refuses(&format!("{writes}git add late && git commit -m x"));
    assert!(told.contains("in this call itself, line 2"), "{told}");
    world.passes(&format!("{writes}git add tracked && git commit -m x"));
    world.refuses(&format!("{writes}git add -A && git commit -am x"));
    let ignored = writes.replace("late", "ignored");
    world.passes(&format!("{ignored}git add . && git commit -m x"));
}

#[test]
fn a_line_that_is_taken_out_or_was_there_before_is_not_told() {
    let world = World::new();
    world.write("old", &format!("{}\ntwo\n", token()));
    world.commits("holds it");
    world.git(&["push", "-q"]);
    world.write("old", &format!("{}\nchanged\n", token()));
    world.passes("git commit -am x");
    world.write("old", "two\n");
    world.passes("git commit -am x");
    world.commits("out again");
    world.passes("git push");
}

#[test]
fn a_token_that_a_later_commit_removed_is_found_on_push_until_it_was_pushed() {
    let world = World::new();
    world.write("a", &format!("one\n{}\n", token()));
    world.commits("adds");
    let adds = world.git(&["rev-parse", "HEAD"]);
    world.write("a", "one\n");
    world.commits("removes");
    for push in [
        "git push",
        "git push origin HEAD",
        "git push origin main:topic",
        "git push ../remote main",
        "git checkout -b topic && git push -u origin topic",
        "git push --all",
    ] {
        let told = world.refuses(push);
        let place = format!("a token in a in commit {}, line 2.", &adds[..10]);
        assert!(told.contains(&place), "{push}: {told}");
        assert!(told.contains("still sends the earlier one"), "{told}");
    }
    world.passes("git push --dry-run");
    world.passes("git push origin :topic");
    world.git(&["push", "-q"]);
    world.passes("git push");
}

#[test]
fn a_push_of_the_first_commits_and_of_messages_is_read_whole() {
    let world = World::new();
    world.git(&["remote", "remove", "origin"]);
    world.git(&["remote", "add", "origin", "../elsewhere"]);
    world.git(&[
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        &format!("x\n\n{}", token()),
    ]);
    let told = world.refuses("git push origin main");
    assert!(told.contains("the message of commit"), "{told}");
    assert!(told.contains("line 3"), "{told}");
}

#[test]
fn an_amended_commit_is_judged_as_it_will_be() {
    let world = World::new();
    world.write("a", &format!("{}\n", token()));
    world.write("b", "b\n");
    world.commits("adds");
    world.refuses("git commit --amend --no-edit");
    world.write("a", "clean\n");
    world.refuses("git commit --amend -m x -- b");
    world.passes("git commit --amend --no-edit -- a");
    world.passes("git commit -a --amend --no-edit");
    world.passes("git add a && git commit --amend --no-edit && git push --force-with-lease");
}

#[test]
fn commits_made_again_before_a_push_are_read_or_said_to_be_unread() {
    let world = World::new();
    world.write("a", &format!("{}\n", token()));
    world.commits("adds");
    world.passes("git reset --soft HEAD~1 && git push");
    for again in ["git rebase --root", "git filter-branch x"] {
        let told = world.is_not_fully_read(&format!("{again} && git push"));
        assert!(told.contains("a push in a call of its own"), "{told}");
    }
}

#[test]
fn a_commit_whose_message_ends_in_no_newline_is_read_like_any_other() {
    let world = World::new();
    let commit = |message: &str| {
        world.write(".git/message", message);
        world.git(&["add", "-A"]);
        world.git(&[
            "commit",
            "-q",
            "--allow-empty",
            "--cleanup=verbatim",
            "-F",
            ".git/message",
        ]);
        world.git(&["rev-parse", "HEAD"])[..10].to_owned()
    };
    world.write("a", "one\n");
    commit("x");
    let second = commit(&format!("y\n\n{}", token()));
    let told = world.refuses("git push");
    let place = format!("the message of commit {second}, line 3.");
    assert!(told.contains(&place), "{told}");

    world.git(&["reset", "-q", "--hard", "origin/main"]);
    world.write("a", &format!("one\n{}\n", token()));
    let first = commit("x");
    world.write(".env", "MODE=fast\n");
    let second = commit("y");
    let told = world.refuses("git push");
    let place = format!("a token in a in commit {first}, line 2.");
    assert!(told.contains(&place), "{told}");
    assert!(told.contains(&format!(".env in commit {second}")), "{told}");

    world.git(&["push", "-q"]);
    world.write("a", "one\n");
    commit("x");
    world.write("b", "b\n");
    commit("y");
    world.passes("git push");
}

#[test]
fn a_push_after_the_call_changed_what_the_branch_holds_reads_what_would_go() {
    let world = World::new();
    world.git(&["checkout", "-q", "-b", "topic"]);
    world.write("a", &format!("one\n{}\n", token()));
    world.commits("adds");
    let adds = world.git(&["rev-parse", "HEAD"])[..10].to_owned();
    world.git(&["checkout", "-q", "main"]);
    world.passes("git push");
    for changes in [
        "git merge topic && git push",
        "git merge --no-ff -m x topic && git push",
        "git merge --squash topic && git commit -m x",
        "git cherry-pick topic && git push",
        "git cherry-pick main..topic && git push origin HEAD",
        "git cherry-pick -n topic && git commit -m x",
        "git checkout topic && git push",
        "git checkout topic && git push origin HEAD",
        "git checkout topic && git push -u origin topic",
        "git switch topic && git push",
        "git switch -c other topic && git push -u origin other",
        "git switch topic && git switch - && git merge topic && git push",
        "git reset --hard topic && git push",
        "git branch -f other topic && git push origin other",
        "git switch topic && git commit --allow-empty -m x && git push",
        "git switch topic && git commit --amend --no-edit",
    ] {
        let told = world.refuses(changes);
        assert!(told.contains("a token in a"), "{changes}: {told}");
        if changes.ends_with("push") && !changes.contains("amend") {
            assert!(told.contains(&adds), "{changes}: {told}");
        }
    }
    world.write("tracked", "one\ntwo\nmain\n");
    world.commits("clean");
    world.refuses("git merge topic && git push");
    for passes in [
        "git checkout -b new && git push -u origin new",
        "git pull && git push",
        "git pull --rebase origin main && git push",
        "git switch topic && git switch main && git push",
        "git switch topic && git push origin main",
        "git merge main && git push",
        "git branch -M trunk && git push -u origin trunk",
    ] {
        world.passes(passes);
    }
    for unread in [
        "git am x.patch && git push",
        "git merge nowhere && git push",
        "git switch nowhere && git push",
        "git pull ../elsewhere main && git push",
    ] {
        world.is_not_fully_read(unread);
    }
}

#[test]
fn a_revert_that_brings_a_token_back_is_read() {
    let world = World::new();
    world.write("a", &format!("{}\n", token()));
    world.commits("adds");
    world.write("a", "clean\n");
    world.commits("removes");
    world.git(&["push", "-q"]);
    world.refuses("git revert --no-edit HEAD && git push");
    world.refuses("git revert -n HEAD && git commit -m x");
    world.passes("git revert --no-edit HEAD~1 && git push");
}

#[test]
fn a_token_the_call_writes_into_a_tracked_file_is_found_however_it_is_committed() {
    let world = World::new();
    let line = format!("echo 'TOKEN={}' >> tracked", token());
    let whole = format!("cat > tracked <<'EOF'\n{}\nEOF\n", token());
    for commits in [
        format!("{line} && git commit -am x"),
        format!("{line} && git commit --all -m x"),
        format!("{whole}git commit -am x"),
        format!("{whole}git commit -m x tracked"),
        format!("{whole}git commit -m x -- ."),
        format!("{line}; git add -u && git commit -m x"),
        format!("{line}; git add --update . && git commit -m x"),
        format!("{line}; git add '*ed' && git commit -m x"),
    ] {
        let told = world.refuses(&commits);
        assert!(told.contains("in this call itself"), "{commits}: {told}");
    }
    world.write("other", "one\n");
    world.commits("other");
    let new = line.replace("tracked", "new");
    for passes in [
        format!("{line}; git commit --allow-empty -m x"),
        format!("{line}; git commit -m x other"),
        format!("{line}; git add -u other && git commit -m x"),
        format!("{new}; git commit -am x"),
        format!("{new}; git add -u && git commit -m x"),
    ] {
        world.passes(&passes);
    }
}

#[test]
fn a_text_file_marked_as_not_to_be_shown_is_read_and_a_binary_one_is_not() {
    for marks in ["*.json -diff\nid_ed25519 binary\n", "* binary\n"] {
        let world = World::new();
        world.write(".gitattributes", marks);
        world.commits("marks");
        world.git(&["push", "-q"]);
        world.write("a.json", &format!("one\n{}\n", token()));
        world.write("id_ed25519", "x\n");
        world.git(&["add", "-A"]);
        let told = world.refuses("git commit -m x");
        assert!(told.contains("a token in a.json, line 2"), "{told}");
        assert!(told.contains("id_ed25519, a file"), "{told}");
        world.commits("adds");
        let told = world.refuses("git push");
        assert!(told.contains("a token in a.json in commit"), "{told}");
        assert!(told.contains("id_ed25519 in commit"), "{told}");
    }
    let world = World::new();
    world.write("a", &format!("\0\n{}\n", token()));
    world.git(&["add", "-A"]);
    world.passes("git commit -m x");
    world.commits("adds");
    world.passes("git push");
    world.write(".env", "\0\n");
    world.refuses("git add -A && git commit -m x");
    world.commits("adds");
    world.refuses("git push");
}

#[test]
fn a_file_taken_out_in_the_same_call_is_not_read() {
    let world = World::new();
    world.write("a", "a\n");
    world.commits("clean");
    world.write(".env", &format!("TOKEN={}\n", token()));
    world.passes("git add . && git restore --staged .env && git commit -m x");
    world.passes("git add . && git reset .env && git commit -m x");
    world.git(&["add", ".env"]);
    world.refuses("git commit -m x");
    for takes_out in [
        "git rm --cached .env",
        "git rm -f .env",
        "git restore --staged .env",
        "git reset -q .env",
    ] {
        world.passes(&format!("{takes_out} && git commit -m x"));
        world.passes(&format!("{takes_out} && git commit -am x"));
    }
    world.refuses("git rm --cached .env && git add -A && git commit -m x");
    world.commits("holds it");
    world.refuses("git commit --amend --no-edit");
    for takes_out in ["git rm --cached .env", "git rm -f .env"] {
        world.passes(&format!("{takes_out} && git commit --amend --no-edit"));
        world.passes(&format!("{takes_out} && git commit -a --amend --no-edit"));
        world.passes(&format!(
            "{takes_out} && git commit --amend --no-edit && git push"
        ));
    }
    world.refuses("git rm --cached .env && git add -A && git commit --amend --no-edit");
    world.is_not_fully_read(
        "git rm --cached .env && echo .env >> .gitignore && git add -A && git commit --amend --no-edit",
    );
    world.write(".gitignore", ".env\n");
    world.passes("git rm --cached .env && git add -A && git commit --amend --no-edit");
    world.passes("git reset HEAD~1 && git add -A && git commit -m x && git push");
}

#[test]
fn changes_restored_from_a_stash_before_a_commit_are_reported_as_unread() {
    let world = World::new();
    world.write("tracked", &format!("{}\n", token()));
    world.git(&["stash", "push", "-q"]);
    for command in [
        "git stash pop && git commit -am x",
        "git stash apply && git add -A && git commit -m x",
        "git stash apply --index stash@{0} && git commit -am x",
    ] {
        let told = world.is_not_fully_read(command);
        assert!(told.contains("stash"), "{told}");
        shows_nothing_of(&token(), &told);
    }
    world.passes("git stash list && git commit -am x");
    world.passes("git stash show -p && git commit -am x");
    world.passes("git stash pop && git push");
}

#[test]
fn files_an_add_may_pick_up_after_a_gitignore_changes_are_reported_as_unread() {
    let world = World::new();
    world.write(".gitignore", ".env\n");
    world.commits("ignore the environment");
    world.write(".env", &format!("TOKEN={}\n", token()));
    for change in [
        "echo target > .gitignore",
        "cat > .gitignore <<'EOF'\ntarget\nEOF\ntrue",
        "rm .gitignore",
        "sed -i /env/d .gitignore",
        "echo target | tee .gitignore",
        "echo '!.env' >> .gitignore",
        "cat patterns | tee -a .gitignore",
        "> .gitignore",
        "echo .env >> .gitignore && echo target > .gitignore",
    ] {
        let told = world.is_not_fully_read(&format!("{change} && git add -A && git commit -m x"));
        assert!(told.contains(".gitignore"), "{change}: {told}");
        shows_nothing_of(&token(), &told);
    }
    world.passes("echo target >> .gitignore && git add -A && git commit -m x");
    world.passes("echo .env > .gitignore && git add -A && git commit -m x");
    world.passes("git add -A && rm .gitignore && git commit -m x");
    world.passes("rm .gitignore && git add -u && git commit -m x");
    world.passes("rm .gitignore && git add tracked && git commit -m x");
    world.refuses("rm .gitignore && git add -f .env && git commit -m x");
}

#[test]
fn a_pipeline_can_expose_a_file_before_the_last_command_of_a_group() {
    let world = World::new();
    world.write(".gitignore", ".env\n");
    world.write(".env", "local\n");
    for pipe in [
        "{ echo '!.env'; echo target; } | tee -a .gitignore",
        "(echo '!.env'; echo target) | tee -a .gitignore",
        "{ echo '!.env'; echo target; } | cat >> .gitignore",
    ] {
        let told = world.is_not_fully_read(&format!("{pipe} && git add -A && git commit -m x"));
        assert!(told.contains(".gitignore"), "{pipe}: {told}");
    }
}

#[test]
fn an_edit_can_leave_an_earlier_pattern_in_place() {
    let world = World::new();
    world.write(".env", "local\n");
    world.commits("holds it");
    world.write("patterns", ".env\n");
    for change in [
        "echo .env >> .gitignore && sed -i /foo/d .gitignore",
        "echo .env >> .gitignore && perl -i -pe 's/foo/bar/' .gitignore",
        "cp patterns .gitignore",
        "mv patterns .gitignore",
    ] {
        let told = world.is_not_fully_read(&format!(
            "git rm --cached .env && {change} && git add -A && git commit --amend --no-edit"
        ));
        assert!(
            told.contains("whether git ignores .env"),
            "{change}: {told}"
        );
    }
    world.refuses("git rm --cached .env && echo .env >> .gitignore && rm .gitignore && git add -A && git commit --amend --no-edit");
}

#[test]
fn touching_an_ignore_file_leaves_the_rules_alone() {
    let world = World::new();
    world.write("ignored", "local\n");
    world.passes("touch .gitignore && echo target >> .gitignore && git add -A && git commit -m x");
}

#[test]
fn git_can_restore_an_ignore_file_before_staging() {
    let world = World::new();
    world.write(".gitignore", ".env\n");
    world.write(".env", "local\n");
    for change in [
        "git checkout -- .gitignore",
        "git restore .gitignore",
        "git reset --hard",
        "git stash",
        "git stash push -- .gitignore",
    ] {
        let told = world.is_not_fully_read(&format!("{change} && git add -A && git commit -m x"));
        assert!(told.contains(".gitignore"), "{change}: {told}");
    }
    world.passes("git restore tracked && git add -A && git commit -m x");
    world.passes("git restore --staged .gitignore && git add -A && git commit -m x");
    world.passes("git restore .gitignore && git add tracked && git commit -m x");
    world.passes(
        "git restore .gitignore && echo .env > .gitignore && git add -A && git commit -m x",
    );
    world.is_not_fully_read(
        "echo .env > .gitignore && git restore .gitignore && git add -A && git commit -m x",
    );
    world.commits("ignore the environment");
    for change in [
        "git checkout HEAD~1 -- .gitignore",
        "git reset --hard HEAD~1",
    ] {
        let told = world.is_not_fully_read(&format!("{change} && git add -A && git commit -m x"));
        assert!(told.contains(".gitignore"), "{change}: {told}");
    }
    world.passes("git reset --hard && git add -A && git commit -m x");
}

#[test]
fn switching_to_a_commit_that_drops_an_ignore_rule_can_expose_a_secret() {
    let world = World::new();
    world.git(&["switch", "-c", "topic"]);
    world.write(".gitignore", ".env\n");
    world.commits("ignore the environment");
    world.write(".env", &token());
    for change in [
        "git switch main",
        "git checkout main",
        "git switch -c other main",
        "git revert --no-edit HEAD",
        "git revert -n HEAD",
    ] {
        let told = world.is_not_fully_read(&format!("{change} && git add -A && git commit -m x"));
        assert!(told.contains(".gitignore"), "{change}: {told}");
    }
    world.passes("git switch -c other && git add -A && git commit -m x");
    world.passes("git switch main && git add -u && git commit -m x");
    world.passes("git switch main && echo .env > .gitignore && git add -A && git commit -m x");
}

#[test]
fn taking_in_a_commit_that_removes_a_nested_ignore_file_can_expose_a_secret() {
    let world = World::new();
    world.write("sub/.gitignore", ".env\n");
    world.commits("ignore the environment");
    world.git(&["branch", "topic"]);
    world.git(&["rm", "sub/.gitignore"]);
    world.commits("remove the rule");
    world.git(&["push", "-q"]);
    world.git(&["switch", "topic"]);
    world.write("sub/.env", &token());
    for change in [
        "git merge main",
        "git merge --no-ff main",
        "git merge --squash main",
        "git cherry-pick main",
        "git cherry-pick -n main",
        "git pull origin main",
    ] {
        let told = world.is_not_fully_read(&format!("{change} && git add sub && git commit -m x"));
        assert!(told.contains(".gitignore"), "{change}: {told}");
    }
    world.passes("git merge main && git add tracked && git commit -m x");
    world.passes("git merge HEAD~1 && git add -A && git commit -m x");
}

#[test]
fn xargs_can_supply_a_negated_ignore_pattern_that_exposes_a_secret() {
    let world = World::new();
    world.write(".gitignore", ".env\n");
    world.write(".env", &token());
    world.write("patterns", "!.env\n");
    for change in [
        "cat patterns | xargs echo >> .gitignore",
        "cat patterns | xargs -I{} echo {} >> .gitignore",
        "cat patterns | xargs -I@ printf '%s\\n' @ | tee -a .gitignore",
        "xargs printf '%s\\n' < patterns >> .gitignore",
    ] {
        let told = world.is_not_fully_read(&format!("{change} && git add -A && git commit -m x"));
        assert!(told.contains(".gitignore"), "{change}: {told}");
    }
    world.passes("echo '{}' >> .gitignore && git add -A && git commit -m x");
}

#[test]
fn unchanged_ignore_files_above_and_below_a_replacement_still_apply() {
    let world = World::new();
    world.write(".gitignore", ".env\n");
    world.write("sub/.env", "local\n");
    world.passes("echo '*.log' > sub/.gitignore && git add -A && git commit -m x");
    world.write(".gitignore", "target\n");
    world.write("sub/.gitignore", ".env\n");
    world.passes("echo '*.log' > .gitignore && git add -A && git commit -m x");
    world.is_not_fully_read("echo '!.env' > sub/.gitignore && git add -A && git commit -m x");
}

#[test]
fn an_append_starts_on_a_new_line_after_a_heredoc_or_here_string() {
    let world = World::new();
    world.write(".gitignore", ".env\n");
    world.write(".env", "local\n");
    for first in [
        "cat >> .gitignore <<'EOF'\ntarget\nEOF\n",
        "tee -a .gitignore <<< target && ",
    ] {
        world.is_not_fully_read(&format!(
            "{first}echo '!.env' >> .gitignore && git add -A && git commit -m x"
        ));
    }
    for first in [
        "cat > .gitignore <<'EOF'\n.env\nEOF\n",
        "tee .gitignore <<< .env && ",
    ] {
        world.passes(&format!(
            "{first}echo target >> .gitignore && git add -A && git commit -m x"
        ));
    }
}

#[test]
fn only_the_shell_knows_what_an_expansion_appends_to_an_ignore_file() {
    let world = World::new();
    world.write(".gitignore", ".env\n");
    world.write(".env", "local\n");
    world.write("patterns", "!.env\n");
    for change in [
        "echo \"$(cat patterns)\" >> .gitignore",
        "printf '%s\\n' \"$PATTERN\" >> .gitignore",
        "echo `cat patterns` | tee -a .gitignore",
        "cat >> .gitignore <<EOF\n$(cat patterns)\nEOF\ntrue",
        "tee -a .gitignore <<< \"$PATTERN\"",
    ] {
        let told = world.is_not_fully_read(&format!("{change} && git add -A && git commit -m x"));
        assert!(told.contains(".gitignore"), "{change}: {told}");
    }
    world.passes("echo '$PATTERN' >> .gitignore && git add -A && git commit -m x");
    world.passes("cat >> .gitignore <<'EOF'\n$(cat patterns)\nEOF\ngit add -A && git commit -m x");
}

#[test]
fn an_edited_gitignore_matters_only_below_its_folder_and_within_the_add() {
    let world = World::new();
    world.write("sub/.gitignore", ".env\n");
    world.commits("ignore the environment in sub");
    world.write("sub/.env", &format!("TOKEN={}\n", token()));
    world.is_not_fully_read("cd sub && rm .gitignore && git add . && git commit -m x");
    world.is_not_fully_read("rm sub/.gitignore && git add sub && git commit -m x");
    world.passes("rm sub/.gitignore && git add tracked && git commit -m x");
    world.passes("echo .env | tee -a sub/.gitignore && git add -A && git commit -m x");
}

#[test]
fn an_ignore_pattern_can_come_from_a_pipe_or_a_redirected_group() {
    let world = World::new();
    world.write(".env", &format!("TOKEN={}\n", token()));
    world.commits("holds it");
    world.write("patterns", ".env\n");
    for change in [
        "echo .env | tee -a .gitignore",
        "printf '%s\\n' target .env | cat >> .gitignore",
        "{ echo target; echo .env; } >> .gitignore",
        "cat patterns | tee -a .gitignore",
        "{ echo .env; echo target; } | tee -a .gitignore",
        "(echo .env; echo target) | tee -a .gitignore",
        "{ echo .env; echo target; } | cat >> .gitignore",
        "echo \"$(cat patterns)\" >> .gitignore",
        "printf '%s\\n' \"$PATTERN\" | tee -a .gitignore",
    ] {
        let told = world.is_not_fully_read(&format!(
            "git rm --cached .env && {change} && git add -A && git commit --amend --no-edit"
        ));
        assert!(told.contains("whether git ignores .env"), "{told}");
    }
    world.refuses("git rm --cached .env && echo target | tee -a .gitignore && git add -A && git commit --amend --no-edit");
}

#[test]
fn a_new_file_is_read_unless_what_the_call_writes_into_a_gitignore_matches_it() {
    let world = World::new();
    let reads = [
        "echo target >> .gitignore && git add a.rs .gitignore && git commit -m x",
        "echo target >> .gitignore && git add -A && git commit -m 'Add a.rs'",
        "echo '# not a.rs' >> .gitignore && git add -A && git commit -m x",
        "echo target a.rs >> .gitignore && git add -A && git commit -m x",
        "printf '%s\\n' target '!a.rs' >> .gitignore && git add . && git commit -m x",
        "cat >> .gitignore <<'EOF'\ntarget\nb.rs\nEOF\ngit add -A && git commit -m 'Add a.rs'",
        "mkdir -p sub && echo a.rs > sub/.gitignore && git add -A && git commit -m x",
        "echo a.rs >> .gitignore; git add a.rs; git commit -m x",
        "git add -A && echo a.rs >> .gitignore && git commit -m x",
        "sed -i 's/ignored/target/' .gitignore && git add -A && git commit -m 'Add a.rs'",
    ];
    world.write("a.rs", "one\n");
    for clean in reads {
        world.passes(clean);
    }
    world.write("a.rs", &format!("one\n{}\n", token()));
    for command in reads {
        let told = world.refuses(command);
        assert!(told.contains("a token in a.rs, line 2."), "{told}");
    }
    for ignores in [
        "echo a.rs >> .gitignore",
        "echo -e 'target\\n*.rs' >> .gitignore",
        "printf 'target\\n/a.rs\\n' >> .gitignore",
        "printf '%s\\n' target a.rs >> .gitignore",
        "cat >> .gitignore <<'EOF'\ntarget\na.rs\nEOF\ntrue",
        "tee -a .gitignore <<< a.rs",
    ] {
        let told = world.is_not_fully_read(&format!("{ignores} && git add -A && git commit -m x"));
        assert!(told.contains("whether git ignores a.rs"), "{told}");
    }
}

#[test]
fn a_change_given_up_in_the_work_tree_leaves_what_is_staged() {
    let world = World::new();
    world.write("tracked", &format!("{}\n", token()));
    world.passes("git checkout -- tracked && git add -A && git commit -m x");
    world.passes("git restore tracked && git commit --allow-empty -am x");
    world.git(&["add", "tracked"]);
    world.write("tracked", "clean\n");
    world.refuses("git restore tracked && git commit -m x");
    world.passes("git checkout HEAD tracked && git commit --allow-empty -m x");
    world.passes("git reset --hard && git commit --allow-empty -m x");
}

#[test]
fn a_commit_after_a_reset_is_read_against_where_the_reset_went() {
    let world = World::new();
    world.write("a", &format!("one\n{}\n", token()));
    world.commits("adds");
    for again in [
        "git reset --soft HEAD~1 && git commit -m x",
        "git reset HEAD~1 && git add -A && git commit -m x",
        "git reset HEAD~1 && git add a && git commit -m x",
        "git reset --soft HEAD~1 && git commit -m x && git push",
        "git commit --allow-empty -m x && git commit --allow-empty -m y && git push",
    ] {
        let told = world.refuses(again);
        assert!(told.contains("a token in a"), "{again}: {told}");
    }
    world.passes("git reset HEAD~1 && git commit --allow-empty -m x && git push");
    world.passes("git reset --hard HEAD~1 && git commit --allow-empty -m x && git push");
    world.write("a", "one\n");
    world.commits("removes");
    world.refuses("git push");
    for squashes in [
        "git reset --soft HEAD~2 && git commit -m x && git push --force-with-lease",
        "git reset --soft origin/main && git commit -m x && git push",
        "git reset HEAD~2 && git add -A && git commit -m x && git push",
        "git commit --allow-empty -m x && git reset --soft origin/main && git commit -m y && git push",
    ] {
        world.passes(squashes);
    }
}

#[test]
fn a_second_commit_after_an_amended_one_leaves_the_old_one_out_of_the_push() {
    let world = World::new();
    world.write("a", &format!("{}\n", token()));
    world.commits("adds");
    world.write("a", "clean\n");
    world.passes(
        "git commit -a --amend --no-edit && git commit --allow-empty -m x && git push --force-with-lease",
    );
    world.passes("git commit --amend --no-edit a && git commit --allow-empty -m x && git push");
}

#[test]
fn a_message_that_a_commit_keeps_or_takes_from_another_is_read() {
    let world = World::new();
    let message = format!("x\n\n{}", token());
    world.git(&["commit", "-q", "--allow-empty", "-m", &message]);
    for keeps in [
        "git commit --amend --no-edit",
        "git commit --amend --no-edit && git push",
        "git commit --amend --trailer 'a: b' && git push",
        "git commit --allow-empty -C HEAD",
        "git commit --allow-empty --reuse-message=HEAD",
        "git commit --allow-empty --fixup=amend:HEAD",
    ] {
        let told = world.refuses(keeps);
        assert!(told.contains("the message of commit"), "{keeps}: {told}");
        assert!(told.contains("line 3"), "{keeps}: {told}");
    }
    world.passes("git commit --amend -m y && git push");
    world.passes("git commit --amend -C HEAD~1 && git push");
    world.passes("git commit --allow-empty --fixup HEAD");
}

#[test]
fn what_an_amended_merge_keeps_of_its_own_is_read_and_its_other_side_still_goes() {
    for marks in ["", "* -diff\n"] {
        let world = World::new();
        world.write(".gitattributes", marks);
        world.commits("marks");
        world.git(&["push", "-q"]);
        let merge = |theirs: &str| {
            world.git(&["checkout", "-q", "--force", "-B", "topic", "origin/main"]);
            world.write("tracked", "one\ntopic\n");
            world.write("theirs", theirs);
            world.commits("theirs");
            world.write("theirs", "clean\n");
            world.commits("clean");
            world.git(&["checkout", "-q", "-B", "main", "origin/main"]);
            world.write("tracked", "one\nmain\n");
            world.commits("ours");
            world.git(&["merge", "-q", "-s", "ours", "--no-edit", "topic"]);
        };
        merge("fine\n");
        world.passes("git commit --amend --no-edit && git push");
        world.write("tracked", &format!("one\nmain\n{}\n", token()));
        world.git(&["commit", "-qa", "--amend", "--no-edit"]);
        for keeps in [
            "git push",
            "git commit --amend --no-edit",
            "git commit --amend --no-edit && git push",
            "git commit --amend -m x && git push",
        ] {
            let told = world.refuses(keeps);
            assert!(told.contains("a token in tracked"), "{keeps}: {told}");
            assert!(told.contains("line 3"), "{keeps}: {told}");
        }
        world.write("tracked", "one\nmain\n");
        world.passes("git commit -a --amend --no-edit && git push");
        merge(&format!("{}\n", token()));
        world.passes("git commit --amend --no-edit");
        let told = world.refuses("git commit --amend --no-edit && git push");
        assert!(told.contains("a token in theirs in commit"), "{told}");
    }
}

#[test]
fn a_merge_under_way_is_read_with_both_its_sides() {
    let world = World::new();
    world.git(&["checkout", "-q", "-b", "topic"]);
    world.write("theirs", &format!("{}\n", token()));
    world.commits("theirs");
    world.git(&["checkout", "-q", "main"]);
    world.git(&["merge", "-q", "--no-ff", "--no-commit", "topic"]);
    world.passes("git commit -m x");
    let told = world.refuses("git commit -m x && git push");
    assert!(told.contains("a token in theirs in commit"), "{told}");
}

#[test]
fn a_token_in_a_text_for_github_is_refused_wherever_the_text_comes_from() {
    let world = World::new();
    world.write("notes.md", &format!("one\n\n{}\n", token()));
    world.write("clean.md", "one\n");
    for (command, place) in [
        (
            "gh issue create -t a --body \"$(cat notes.md)\"",
            "notes.md, line 3",
        ),
        (
            "gh issue create -t a --body \"$(< notes.md)\"",
            "notes.md, line 3",
        ),
        (
            "B=$(cat notes.md); gh pr comment 5 -b \"$B\"",
            "notes.md, line 3",
        ),
        (
            "f=notes.md; gh pr create -t a -b \"$(cat \"$f\")\"",
            "notes.md, line 3",
        ),
        ("gh pr create -t a --body-file notes.md", "notes.md, line 3"),
        ("gh pr edit 5 -F - < notes.md", "notes.md, line 3"),
        ("cat notes.md | gh issue comment 5 -F -", "notes.md, line 3"),
        (
            "gh release create v1 --notes-file=notes.md",
            "notes.md, line 3",
        ),
        ("gh gist create clean.md notes.md", "notes.md, line 3"),
    ] {
        let told = world.refuses(command);
        assert!(told.contains(place), "{command}: {told}");
    }
    let token = token();
    for (command, place) in [
        (
            format!("gh issue create -t {token} -b x"),
            "the text of -t, line 1",
        ),
        (
            format!("gh pr comment 5 --body 'one\n{token}'"),
            "the text of --body, line 2",
        ),
        (
            format!("gh issue comment 5 --body-file - <<'EOF'\none\n{token}\nEOF"),
            "the text on standard input, line 2",
        ),
        (
            format!("gh issue comment 5 --body \"$(cat <<'EOF'\none\n{token}\nEOF\n)\""),
            "the text of --body, line 3",
        ),
        (
            format!("echo {token} > late.md && gh issue comment 5 -F late.md"),
            "this call itself, line 1",
        ),
        (
            format!("git commit --allow-empty -m 'x {token}'"),
            "the commit message, line 1",
        ),
    ] {
        let told = world.refuses(&command);
        assert!(told.contains(place), "{command}: {told}");
    }
    for passes in [
        "gh issue create -t a --body \"$(cat clean.md)\"",
        "cat notes.md; gh issue create -t a --body \"$(cat clean.md)\"",
        "gh issue create -t a --body-file clean.md",
        "gh issue create -t notes.md -b x",
        "gh issue view 5; cat notes.md",
    ] {
        world.passes(passes);
    }
}

#[test]
fn a_file_of_secrets_is_known_by_its_name_and_an_example_or_a_public_key_passes() {
    for (name, text) in [
        (".env", "MODE=fast\n"),
        ("app/.env.local", "MODE=fast\n"),
        ("keys/id_ed25519", "x\n"),
    ] {
        let world = World::new();
        world.write(name, text);
        let told = world.refuses("git add -A && git commit -m x");
        assert!(told.contains(name), "{told}");
        world.commits("adds");
        world.refuses("git push");
        world.refuses(&format!("gh gist create {name}"));
    }
    let world = World::new();
    let hash = "8c3f4e0a5d2b7f6e9a1c4d3b2e5f8a7c6b9d0e1f2a3b4c5d6e7f8a9b0c1d2e3f";
    world.write(".env.example", "API_TOKEN=\nMODE=fast\n");
    world.write(
        "keys/id_ed25519.pub",
        &format!("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI{LETTERS} me@example\n"),
    );
    world.write(
        "Cargo.lock",
        &format!("name = \"a\"\nchecksum = \"{hash}\"\n"),
    );
    world.write(
        "package-lock.json",
        &format!("\"integrity\": \"sha512-{LETTERS}+{LETTERS}/{LETTERS}==\"\n"),
    );
    world.passes("git add -A && git commit -m x");
    world.commits("adds");
    world.passes("git commit --amend --no-edit");
    world.passes("git push");
}

#[test]
fn a_known_test_value_passes_and_another_token_on_the_same_line_does_not() {
    let world = World::new();
    world.write("a", &format!("let a = \"{MADE_UP}\";\n"));
    let commit = "git add a && git commit -m x";
    assert_eq!(looked(&world.call(commit), Known::KNOWN).unwrap(), None);
    world.refuses(commit);
    world.write("a", &format!("[\"{MADE_UP}\", \"{}\"]\n", token()));
    let found = looked(&world.call(commit), Known::KNOWN).unwrap().unwrap();
    assert_eq!(found.answer, Answer::Refuse);
}

#[test]
fn an_unnamed_write_is_reported_even_when_another_file_is_named() {
    let world = World::new();
    let told = world
        .is_not_fully_read("touch new && sed -i 's/one/two/' *.md && git add . && git commit -m x");
    assert!(told.contains("which files this call writes"), "{told}");
}

#[test]
fn what_no_reading_of_the_call_tells_is_said_to_be_unread() {
    let world = World::new();
    world.write("new", &format!("{}\n", token()));
    for command in [
        "git add $FILES && git commit -m x",
        "git add -p && git commit -m x",
    ] {
        let told = world.is_not_fully_read(command);
        assert!(told.contains("known only when it runs"), "{told}");
    }
}

#[test]
fn a_push_whose_time_is_up_says_how_much_of_it_was_read() {
    let world = World::new();
    world.write("a", "a\n");
    world.commits("adds");
    let mut call = world.call("git push");
    call.stops_by = Some(os::call_began());
    let found = looked(&call, &[]).unwrap().unwrap();
    assert_eq!(found.answer, Answer::Warn);
    let reason = found.advice.reason;
    assert!(reason.contains("not fully read"), "{reason}");
    assert!(reason.contains("the newest 0 of the commits"), "{reason}");
}

#[test]
fn distinguish_variable_file_names_from_sed_programs() {
    let world = World::new();
    world.passes("sed -n '$p' tracked | gh issue comment 5 --body-file -");
    world.is_not_fully_read("gh issue comment 5 --body-file $MISSING/notes");
}
