use std::process::Command;

use wf::guard::where_it_is_or_would_be;
use wf::report::shell::{everything_ran_from, files_written};

use super::*;

const LETTERS: &str = "Ab3dE5gH7jK9mN1pQ3sT5vW7xY9zB1cD3fG5";
const MADE_UP: &str = concat!("gh", "p_Zz9yX8wV7uT6sR5qP4oN3mL2kJ1iH0gF9eD8");

struct Known;

impl TestValues for Known {
    const KNOWN: &'static [&'static str] = &[MADE_UP];
}

struct World {
    dir: tempfile::TempDir,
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
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let world = World { dir };
        world.git_in(".", &["init", "-q", "--bare", "-b", "main", "remote"]);
        world.git_in(".", &["init", "-q", "-b", "main", "a"]);
        for (key, value) in [
            ("user.name", "Ada"),
            ("user.email", "a@example.com"),
            ("commit.gpgSign", "false"),
            ("core.excludesFile", "/dev/null"),
        ] {
            world.git(&["config", key, value]);
        }
        world.write("tracked", "one\ntwo\n");
        world.write(".gitignore", "ignored\n");
        world.commits("first");
        world.git(&["remote", "add", "origin", "../remote"]);
        world.git(&["push", "-q", "-u", "origin", "main"]);
        world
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
        let folder = self.folder();
        Call {
            command: command.to_owned(),
            ran: everything_ran_from(command, &folder),
            written: files_written(command, &folder)
                .named
                .iter()
                .map(|file| where_it_is_or_would_be(&folder.join(file)))
                .collect(),
            stops_by: None,
        }
    }

    fn finds(&self, command: &str) -> Option<Found> {
        looked(&self.call(command), &[]).unwrap()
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
fn commits_made_again_before_a_push_are_said_to_be_unread() {
    let world = World::new();
    world.write("a", &format!("{}\n", token()));
    world.commits("adds");
    let told = world.is_not_fully_read("git reset --soft HEAD~1 && git push");
    assert!(told.contains("a push in a call of its own"), "{told}");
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
