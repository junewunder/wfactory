use std::process::Command;

use wf::guard::where_it_is_or_would_be;
use wf::report::shell::{everything_ran_from, files_written};

use super::*;

const HOME: &str = "/home/adalove";
const HOST: &str = "quill-desk";

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let world = World { dir };
        world.git_in(".", &["init", "-q", "--bare", "-b", "main", "remote"]);
        world.git_in(".", &["init", "-q", "-b", "main", "a"]);
        let list = world.dir.path().join("list");
        std::fs::write(&list, "ann\n/plum-[0-9]+/\n").unwrap();
        for (key, value) in [
            ("user.name", "Ann"),
            ("user.email", "ann@example.com"),
            ("commit.gpgSign", "false"),
            ("core.excludesFile", "/dev/null"),
            (lane::LIST_SETTING, list.to_str().unwrap()),
        ] {
            world.git(&["config", key, value]);
        }
        world.write("tracked", "one\n  see /home/adalove/notes\ntwo\n");
        world.commits("first");
        world.git(&["remote", "add", "origin", "../remote"]);
        world.git(&["push", "-q", "-u", "origin", "main"]);
        world
    }

    fn on_github(self) -> World {
        let address = "https://github.com/ann/tools.git";
        self.git(&["remote", "set-url", "origin", address]);
        self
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
            moment: Moment::BeforeItRuns,
            command: command.to_owned(),
            its_scripts: String::new(),
            ran: everything_ran_from(command, &folder),
            written: files_written(command, &folder)
                .named
                .iter()
                .map(|file| where_it_is_or_would_be(&folder.join(file)))
                .collect(),
            stops_by: None,
        }
    }

    fn known(&self) -> Known {
        let machine = Machine {
            host: format!("{HOST}.example.net"),
            home: Some(PathBuf::from(HOME)),
            account: Some(String::from("adalove")),
        };
        Known::in_folder(&self.folder(), &machine)
    }

    fn gh(&self, visibility: Option<&str>) -> Gh {
        let program = self.dir.path().join("gh");
        let answer = match visibility {
            Some(visibility) => format!("echo {visibility}"),
            None => String::from("exit 1"),
        };
        let asked = self.dir.path().join("asked");
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\n{answer}\n",
            asked.display()
        );
        os::write_program(&program, script).unwrap();
        let mut gh = Gh::on(wf::SystemClock);
        gh.program = program;
        gh.backoff.file = Some(self.dir.path().join("kept/github.json"));
        gh
    }

    fn finds(&self, command: &str) -> Option<Found> {
        looked(&self.call(command), &self.known(), &self.gh(None)).unwrap()
    }

    #[track_caller]
    fn refuses(&self, command: &str, says: &str) {
        let found = self
            .finds(command)
            .unwrap_or_else(|| panic!("passes: {command}"));
        assert_eq!(found.answer, Answer::Refuse, "{command}: {found:?}");
        let reason = &found.advice.reason;
        assert!(reason.contains(says), "{command}: {reason}");
        assert!(!found.advice.instead.contains("ann"), "{found:?}");
    }

    #[track_caller]
    fn passes(&self, command: &str) {
        assert_eq!(self.finds(command), None, "{command}");
    }
}

#[test]
fn a_home_path_in_a_staged_file_is_refused_with_its_file_line_and_word() {
    let world = World::new();
    world.write("src/a.rs", "one\nlet a = \"/home/adalove/x\";\n");
    world.git(&["add", "src/a.rs"]);
    world.refuses(
        "git commit -m x",
        "the home folder's path \"/home/adalove\" in src/a.rs, line 2.",
    );
    world.write("src/a.rs", "/home/adalovelace/x and an announcement\n");
    world.passes("git commit -am x");
}

#[test]
fn a_host_name_in_the_body_of_a_pull_request_is_refused() {
    let world = World::new();
    let says = "this machine's host name \"quill-desk\" in the text of --body, line 2";
    world.refuses("gh pr create --title a --body 'x\non quill-desk'", says);
    world.write("body.md", "seen on Quill-Desk.example.net\n");
    world.refuses(
        "gh pr create -t a -F body.md",
        "\"Quill-Desk.example.net\" in body.md, line 1",
    );
    world.refuses("gh issue comment 5 --body \"$(cat body.md)\"", "in body.md");
    world.passes("gh pr create --title a --body 'on a quill-desktop'");
}

#[test]
fn a_listed_word_in_a_branch_name_is_refused_until_the_remote_has_that_branch() {
    let world = World::new();
    let says = "the person's listed word \"ann\" in the branch name.";
    world.passes("git switch -c fix && git push -u origin fix");
    for command in [
        "git switch -c ann/fix && git push -u origin ann/fix",
        "git push origin HEAD:ann/fix",
        "git push origin main:refs/heads/ann/fix",
        "gh pr create --head ann/fix --title a --body b",
    ] {
        world.refuses(command, says);
    }
    world.passes("git push origin :ann/fix");
    world.git(&["switch", "-q", "-c", "ann/fix"]);
    for command in [
        "git push -u origin HEAD",
        "git commit --allow-empty -m x",
        "gh pr create --title a --body b",
    ] {
        world.refuses(command, says);
    }
    world.passes("git branch -m fix && git commit --allow-empty -m x");
    world.git(&["push", "-q", "origin", "ann/fix"]);
    world.passes("git commit --allow-empty -m x");
}

#[test]
fn a_message_and_a_path_are_read_and_the_author_is_left_alone() {
    let world = World::new();
    world.refuses(
        "git commit --allow-empty -m 'As Ann said'",
        "\"Ann\" in the commit message, line 1",
    );
    world.git(&["commit", "-q", "--allow-empty", "-m", "clean"]);
    world.passes("git push");
    world.git(&["commit", "-q", "--allow-empty", "-m", "x\n\non plum-42"]);
    world.refuses("git push", "\"plum-42\" in the message of commit");
    world.git(&["reset", "-q", "--hard", "origin/main"]);
    world.write("notes/ann.md", "x\n");
    world.refuses("git add . && git commit -m x", "in the path notes/ann.md");
}

#[test]
fn a_line_that_stood_on_the_default_branch_passes_where_it_is_moved_to() {
    let world = World::new();
    world.write("tracked", "one\ntwo\n");
    world.write("moved", "see /home/adalove/notes\n");
    world.passes("git add -A && git commit -m x");
    world.commits("moves");
    world.passes("git push");
    world.write("moved", "now see /home/adalove/notes\n");
    world.refuses("git commit -am x", "in moved, line 1");
}

#[test]
fn a_path_the_call_only_works_with_is_not_sent_and_one_it_writes_is() {
    let world = World::new();
    world.write("body.md", "clean\n");
    let writes = |text: &str| {
        format!(
            "cd {} && ls /home/adalove; echo '{text}' > new; git add new && git commit -m x",
            world.folder().display()
        )
    };
    world.passes(&writes("clean"));
    world.refuses(&writes("see /home/adalove"), "in this call itself, line 1");
    world.passes("gh issue create -t a -b \"$(cat /home/adalove/body.md)\"");
    world.refuses(
        "gh issue create -t a -b \"$(cat <<'EOF'\nsee /home/adalove\nEOF\n)\"",
        "in the text of -b, line 2",
    );
}

#[test]
fn a_listed_word_passes_in_the_repositorys_own_address_alone() {
    let world = World::new().on_github();
    for passes in [
        "git commit --allow-empty -m 'See https://github.com/ann/tools/issues/3'",
        "gh issue comment 5 --body 'As in ann/tools#3'",
        "git push origin HEAD:wf/github-ann-tools-3",
    ] {
        world.passes(passes);
    }
    world.refuses("gh issue comment 5 --body 'Ask ann'", "\"ann\"");
    world.refuses("gh issue comment 5 -R joe/x --body 'ann/tools'", "\"ann\"");
    world.passes("gh issue comment 5 -R ann/x --body 'See ann/x#2'");
}

#[test]
fn in_a_private_repository_the_guard_is_off_unless_the_person_says_otherwise() {
    let world = World::new().on_github();
    let call = world.call("git commit --allow-empty -m 'Ask ann'");
    let found = |visibility| {
        let _ = std::fs::remove_dir_all(world.dir.path().join("kept"));
        looked(&call, &world.known(), &world.gh(visibility)).unwrap()
    };
    assert_eq!(found(Some("private")), None);
    for visibility in [Some("public"), Some("internal"), None] {
        assert!(found(visibility).is_some(), "{visibility:?}");
    }
    let gh = world.gh(Some("private"));
    let elsewhere = world.call("gh gist create --desc 'Ask ann' tracked");
    assert!(looked(&elsewhere, &world.known(), &gh).unwrap().is_some());
    world.git(&["config", known::HOLDS_IN_PRIVATE_TOO_SETTING, "true"]);
    assert!(found(Some("private")).is_some());
}

#[test]
fn github_is_asked_only_once_and_only_when_something_was_found() {
    let world = World::new().on_github();
    let gh = world.gh(Some("private"));
    let asked = || std::fs::read_to_string(world.dir.path().join("asked")).unwrap_or_default();
    let finds = |command: &str| looked(&world.call(command), &world.known(), &gh).unwrap();
    assert_eq!(finds("git commit --allow-empty -m clean"), None);
    assert_eq!(asked(), "");
    for _ in 0..2 {
        assert_eq!(finds("git commit --allow-empty -m 'Ask ann'"), None);
    }
    assert_eq!(asked(), "api repos/ann/tools --jq .visibility\n");
}

#[test]
fn a_list_that_cannot_be_read_is_told_without_its_path() {
    let world = World::new();
    let gone = world.dir.path().join("gone-list");
    world.git(&["config", lane::LIST_SETTING, gone.to_str().unwrap()]);
    let found = world.finds("git commit --allow-empty -m x").unwrap();
    assert_eq!(found.answer, Answer::Warn);
    assert!(found.advice.reason.contains("1 of the lists"), "{found:?}");
    assert!(!format!("{found:?}").contains("gone-list"), "{found:?}");
}

#[test]
fn what_went_out_is_told_after_the_call_even_on_the_default_branch() {
    let world = World::new();
    world.write("new", "on quill-desk\n");
    world.commits("adds");
    let after = |command: &str| {
        looked_after(&mut world.call(command), &world.known(), &world.gh(None)).unwrap()
    };
    let told = after("git commit -m adds").unwrap().happened;
    assert!(told.contains("newest commits"), "{told}");
    assert!(told.contains("\"quill-desk\" in new in commit"), "{told}");
    world.git(&["push", "-q"]);
    let told = after("git push").unwrap().happened;
    assert!(told.contains("may have sent out"), "{told}");
}

#[test]
fn a_name_that_tells_nobody_apart_is_not_looked_for() {
    let folder = tempfile::tempdir().unwrap();
    let machine = Machine {
        host: String::from("localhost.localdomain"),
        home: Some(PathBuf::from("/root")),
        account: Some(String::from("root")),
    };
    let known = Known::in_folder(folder.path(), &machine);
    assert_eq!(known.found_in("root at localhost has /root/x"), []);
}
