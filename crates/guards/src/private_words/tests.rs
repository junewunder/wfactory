use std::cell::OnceCell;
use std::process::Command;

use test_services::MadeOnce;
use wf::report::shell::everything_ran_from;

use super::*;
use crate::git::answers::Answers;
use crate::git::{MadeFolder, write_settings};

const HOME: &str = "/home/adalove";
const HOST: &str = "quill-desk";

struct World {
    dir: MadeFolder,
    beside: tempfile::TempDir,
    lists_at_first: OnceCell<Lists>,
    gh_that_fails: OnceCell<Gh>,
    answers: Answers,
}

impl World {
    fn new() -> World {
        static MADE: MadeOnce = MadeOnce::new();
        World::at(MadeFolder::copy_of(&MADE, |dir| {
            World::at(dir).pushes_a_first_commit();
        }))
    }

    fn at(dir: MadeFolder) -> World {
        World {
            dir,
            beside: tempfile::tempdir().unwrap(),
            lists_at_first: OnceCell::new(),
            gh_that_fails: OnceCell::new(),
            answers: Answers::default(),
        }
    }

    fn pushes_a_first_commit(&self) {
        let world = self;
        world.git_in(".", &["init", "-q", "--bare", "-b", "main", "remote"]);
        world.git_in(".", &["init", "-q", "-b", "main", "a"]);
        let list = world.dir.path().join("list");
        std::fs::write(&list, "ann\n/plum-[0-9]+/\n").unwrap();
        write_settings(
            &world.dir.path().join("a"),
            &[
                ("user.name", "Ann"),
                ("user.email", "ann@example.com"),
                ("commit.gpgSign", "false"),
                ("core.excludesFile", "/dev/null"),
                (lane::LIST_SETTING, list.to_str().unwrap()),
            ],
        );
        world.write("tracked", "one\n  see /home/adalove/notes\ntwo\n");
        world.commits("first");
        world.git(&["remote", "add", "origin", "../remote"]);
        world.git(&["push", "-q", "-u", "origin", "main"]);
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
        Call::in_folder(command, &self.folder())
    }

    fn lists(&self) -> Lists {
        let machine = Machine {
            host: format!("{HOST}.example.net"),
            home: Some(PathBuf::from(HOME)),
            account: Some(String::from("adalove")),
        };
        Lists::from(self.folder(), machine)
    }

    fn gh(&self, visibility: Option<&str>) -> Gh {
        let program = self.beside.path().join("gh");
        let answer = match visibility {
            Some(visibility) => format!("echo {visibility}"),
            None => String::from("exit 1"),
        };
        let asked = self.beside.path().join("asked");
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\n{answer}\n",
            asked.display()
        );
        os::write_program(&program, script).unwrap();
        let mut gh = Gh::on(wf::SystemClock);
        gh.program = program;
        gh.backoff.file = Some(self.beside.path().join("kept/github.json"));
        gh
    }

    fn finds(&self, command: &str) -> Option<Found> {
        let lists = self.lists_at_first.get_or_init(|| self.lists());
        let gh = self.gh_that_fails.get_or_init(|| self.gh(None));
        self.looks(command, lists, gh)
    }

    fn looks(&self, command: &str, lists: &Lists, gh: &Gh) -> Option<Found> {
        self.answers
            .handed_in_while_nothing_changes_in(self.dir.path(), || {
                looked(&self.call(command), lists, gh).unwrap()
            })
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
    fn is_not_looked_through(&self, command: &str) {
        let found = self
            .finds(command)
            .unwrap_or_else(|| panic!("passes: {command}"));
        assert_eq!(found.answer, Answer::Warn, "{command}: {found:?}");
        let reason = &found.advice.reason;
        assert!(reason.contains("known only when it runs"), "{reason}");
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
    let asks = "git commit --allow-empty -m 'Ask ann'";
    let found = |visibility| {
        let _ = std::fs::remove_dir_all(world.beside.path().join("kept"));
        world.looks(asks, &world.lists(), &world.gh(visibility))
    };
    assert_eq!(found(Some("private")), None);
    for visibility in [Some("public"), Some("internal"), None] {
        assert!(found(visibility).is_some(), "{visibility:?}");
    }
    let gh = world.gh(Some("private"));
    let elsewhere = "gh gist create --desc 'Ask ann' tracked";
    assert!(world.looks(elsewhere, &world.lists(), &gh).is_some());
    world.git(&["config", known::HOLDS_IN_PRIVATE_TOO_SETTING, "true"]);
    assert!(found(Some("private")).is_some());
}

#[test]
fn github_is_asked_only_once_and_only_when_something_was_found() {
    let world = World::new().on_github();
    let gh = world.gh(Some("private"));
    let asked = || std::fs::read_to_string(world.beside.path().join("asked")).unwrap_or_default();
    let finds = |command: &str| world.looks(command, &world.lists(), &gh);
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
        looked_after(&mut world.call(command), &world.lists(), &world.gh(None)).unwrap()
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
    let lists = Lists::from(folder.path().to_owned(), machine);
    let known = lists.of_a_call(&everything_ran_from("git push", folder.path())[0]);
    assert_eq!(known.found_in("root at localhost has /root/x"), []);
}

#[test]
fn a_word_the_call_writes_is_told_also_when_its_line_is_not_typed_as_it_is_written() {
    let world = World::new();
    let then = "> new && git add new && git commit -m x";
    for (writes, says) in [
        (
            "echo \"let a = \\\"/home/adalove/x\\\";\"",
            "\"/home/adalove\" in this call itself.",
        ),
        (
            "printf 'on %s\\n' quill-desk",
            "\"quill-desk\" in this call itself.",
        ),
        (
            "printf 'on %b\\n' quill-desk",
            "\"quill-desk\" in this call itself, line 1",
        ),
        (
            "echo \"$(sed 's/one/on quill-desk/' tracked)\"",
            "\"quill-desk\" in this call itself, line 1",
        ),
    ] {
        world.refuses(&format!("{writes} {then}"), says);
    }
    world.refuses(
        "echo \"he said \\\"ask quill-desk\\\"\" | gh issue comment 5 --body-file -",
        "\"quill-desk\" in this call itself.",
    );
}

#[test]
fn what_another_command_writes_into_a_file_that_is_sent_is_read_or_said_to_be_unread() {
    let world = World::new();
    world.write("body.md", "clean\n");
    let says = "\"quill-desk\" in this call itself, line 1";
    for command in [
        "sed -i 's/one/on quill-desk/' tracked && git commit -am x && git push",
        "perl -i -pe 's/one/on quill-desk/' tracked && git commit -am x",
        "sed 's/one/on quill-desk/' tracked > body.md && gh issue create -t a -F body.md",
        "cat tracked | sed 's/one/on quill-desk/' | tee new && git add new && git commit -m x",
        "sed 's/one/on quill-desk/' tracked | gh issue comment 5 -F -",
    ] {
        world.refuses(command, says);
    }
    for command in [
        "cp /home/adalove/body.md new && git add new && git commit -m x",
        "sed 's/one/two/' tracked > new && git add new && git commit -m x",
        "python3 make.py > body.md && gh issue create -t a -F body.md",
        "python3 make.py | gh issue comment 5 -F -",
    ] {
        world.is_not_looked_through(command);
    }
    for command in [
        "sed -i 's/one/two/' tracked && git commit -am x",
        "sed -i 's/quill-desk/HOST/; /ann/d' tracked && git commit -am x",
        "ls /home/adalove; touch new && git add new && git commit -m x",
        "python3 /home/adalove/make.py > /dev/null; git commit --allow-empty -m x",
    ] {
        world.passes(command);
    }
}

#[test]
fn a_new_path_the_call_writes_is_read() {
    let world = World::new();
    world.refuses(
        "touch ann.md && git add ann.md && git commit -m x",
        "in the path ann.md",
    );
    world.refuses(
        "ln -s /home/adalove/notes notes && git add notes && git commit -m x",
        "\"/home/adalove\" in this call itself",
    );
}

#[test]
fn a_substitution_in_a_text_is_read_by_what_it_writes_and_a_literal_one_as_it_stands() {
    let world = World::new();
    world.write("body.md", "clean\n");
    let host = "\"quill-desk\" in the text of";
    let home = "\"/home/adalove\" in the text of --body, line 1";
    for (body, says) in [
        ("\"$(printf 'one\\non quill-desk')\"", host),
        ("\"$(echo on quill-desk)\"", host),
        ("\"`echo on quill-desk`\"", host),
        ("\"$(sed 's/clean/on quill-desk/' body.md)\"", host),
        (
            "\"$(\ncat <<'EOF'\non quill-desk\nEOF\n)\"",
            "\"quill-desk\" in the text of --body, line 3",
        ),
        ("'Run $(ls /home/adalove/x) first'", home),
        ("'Run `ls /home/adalove/x` first'", home),
        ("\"Run \\$(ls /home/adalove/x) first\"", home),
        ("'costs $(5 on quill-desk'", host),
    ] {
        let command = format!("gh pr create --title a --body {body}");
        world.refuses(&command, says);
    }
    world.refuses(
        "b=\"$(echo on quill-desk)\"; gh issue comment 5 --body \"$b\"",
        host,
    );
    world.refuses(
        "git commit --allow-empty -m \"$(echo on quill-desk)\"",
        "\"quill-desk\" in the commit message, line 1",
    );
    for passes in [
        "gh issue comment 5 --body \"$(cat /home/adalove/body.md)\"",
        "gh issue comment 5 --body \"`cat /home/adalove/body.md`\"",
        "b=\"$(cat /home/adalove/body.md)\"; gh issue comment 5 --body \"$b\"",
        "gh issue comment 5 --body \"$(cat body.md) of $(date +%F)\"",
    ] {
        world.passes(passes);
    }
    world.is_not_looked_through("gh issue comment 5 --body \"$(git log -1 --format=%B)\"");
}

#[test]
fn the_list_and_the_setting_of_the_repository_a_call_sends_from_hold_for_it() {
    let world = World::new().on_github();
    world.git_in(".", &["init", "-q", "-b", "main", "b"]);
    let address = "https://github.com/joe/b.git";
    world.git_in("b", &["remote", "add", "origin", address]);
    let list = world.dir.path().join("list-of-b");
    std::fs::write(&list, "marzipan\n").unwrap();
    let listed = ["config", lane::LIST_SETTING, list.to_str().unwrap()];
    world.git_in("b", &listed);
    let gh = world.gh(Some("private"));
    let finds = |command: &str| world.looks(command, &world.lists(), &gh);
    for (into_b, back_in_a) in [
        (
            "cd ../b && git commit --allow-empty -m 'Ask marzipan'",
            "git commit --allow-empty -m 'Ask ann'",
        ),
        (
            "git -C ../b commit --allow-empty -m 'Ask ann'",
            "git -C ../a commit --allow-empty -m 'Ask ann'",
        ),
    ] {
        let holds = |folder: &str, holds: &str| {
            let set = ["config", known::HOLDS_IN_PRIVATE_TOO_SETTING, holds];
            world.git_in(folder, &set);
        };
        holds("a", "false");
        holds("b", "true");
        let found = finds(into_b).unwrap_or_else(|| panic!("passes: {into_b}"));
        assert_eq!(found.answer, Answer::Refuse, "{into_b}: {found:?}");
        assert_eq!(finds(back_in_a), None, "{back_in_a}");
        holds("a", "true");
        holds("b", "false");
        assert_eq!(finds(into_b), None, "{into_b}");
        assert!(finds(back_in_a).is_some(), "{back_in_a}");
    }
    assert_eq!(
        finds("git commit --allow-empty -m 'Ask marzipan'"),
        None,
        "the list of another repository does not hold here"
    );
}

#[test]
fn an_empty_file_and_a_link_are_read_by_their_path_and_where_they_point() {
    let world = World::new();
    let link = world.folder().join("notes");
    std::os::unix::fs::symlink("/home/adalove/notes", &link).unwrap();
    world.refuses(
        "git add -A && git commit -m x",
        "\"/home/adalove\" in notes, line 1",
    );
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("tracked", world.folder().join("ann")).unwrap();
    world.refuses("git add -A && git commit -m x", "in the path ann");
    std::fs::remove_file(world.folder().join("ann")).unwrap();
    world.write("ann/__init__.py", "");
    let says = "\"ann\" in the path ann/__init__.py";
    world.refuses("git add -A && git commit -m x", says);
    world.git(&["add", "-A"]);
    world.refuses("git commit -m x", says);
    world.git(&["commit", "-q", "-m", "x"]);
    world.refuses("git push", says);
    world.git(&["push", "-q"]);
    world.write("ann/__init__.py", "one\n");
    world.passes("git commit -am x");
}

#[test]
fn what_printf_and_echo_write_after_a_nul_is_still_read() {
    let world = World::new();
    for writes in [
        r"printf 'one\0\nquill-desk\n'",
        r"printf '%b' 'one\x00\tquill-desk'",
        r"echo -e 'one\0\tquill-desk'",
    ] {
        world.refuses(
            &format!("{writes} > new && git add new && git commit -m x"),
            "\"quill-desk\" in this call itself",
        );
    }
    world.passes(r"echo $'one\0\nquill-desk' > new && git add new && git commit -m x");
}

#[test]
fn awk_writes_assigned_values_and_strings_after_quoted_patterns() {
    let world = World::new();
    for writes in [
        "awk -v h=quill-desk '{print h}' tracked",
        r"awk -vh='on\tquill-desk' -v n=2 'BEGIN {print h,n}'",
        "gawk --assign=h=quill-desk -e 'BEGIN {print h}'",
        r#"awk '/"/ {print "quill-desk"}' tracked"#,
        r#"awk '$0 ~ /a\/"b/ {print "quill-desk"}' tracked"#,
        r#"awk 'BEGIN {p = "a/b"; sub(/[^/]*$/, "quill-desk", p); sub(/[^/]*$/, "", p); print p}'"#,
        r#"awk 'BEGIN {p = "a/b"; sub(/[^/]*$/, "quill-desk", p); print p}'"#,
        r#"awk '/[/"]/ {print "quill-desk"}'"#,
        r#"awk '{print $1 / 2, "quill-desk"}' tracked"#,
        r#"awk 'BEGIN {print n++ / 2, "quill-desk", 4 / 2}'"#,
        r#"awk 'BEGIN {print n-- / 2, "quill-desk", 4 / 2}'"#,
        "awk '# splits at \\\nBEGIN {print \"quill-desk\"}'",
        r#"gawk 'BEGIN {switch (x) {case /"/: print "quill-desk"; break; case /"/: print 1}}'"#,
        r#"awk 'BEGIN {print /"/, "quill-desk", /"/}'"#,
    ] {
        world.refuses(
            &format!("{writes} > new && git add new && git commit -m x"),
            "\"quill-desk\" in this call itself",
        );
    }
    world.passes(
        r#"awk -v ann=clean '/"quill-desk"/ {print ann}' > new && git add new && git commit -m x"#,
    );
    world.is_not_looked_through("awk '/one\ntwo/' > new && git add new && git commit -m x");
    world.is_not_looked_through(
        r#"awk '/[/"]/ {print "clean"}' > new && git add new && git commit -m x"#,
    );
}

#[test]
fn files_known_only_to_the_shell_are_said_to_be_unread_before_sending() {
    let world = World::new();
    for command in [
        "sed -i 's/one/on quill-desk/' *.md && git commit -am x && git push",
        "for f in a b; do sed -i 's/one/on quill-desk/' $f; done && git commit -am x",
        "sed -i 's/one/on quill-desk/' *.md && gh issue create -t a -F body.md",
    ] {
        world.is_not_looked_through(command);
    }
    world.passes("git commit -am x && sed -i 's/one/on quill-desk/' *.md");
}

#[test]
fn an_unnamed_write_in_a_senders_pipeline_matters_only_before_a_later_send() {
    let world = World::new();
    let pipeline = r#"gh issue create -t a -b b | sed 's/^/quill-desk /' > "$f""#;
    world.is_not_looked_through(&format!("{pipeline} && git add . && git commit -m x"));
    world.passes(pipeline);
    world.passes(&format!("git commit -m x && {pipeline}"));
}

#[test]
fn a_word_a_script_puts_in_behind_an_escape_is_found() {
    let world = World::new();
    let host = "\"quill-desk\" in this call itself";
    let home = "\"/home/adalove\" in this call itself";
    for (script, says) in [
        (r"s/one/one\nquill-desk/", host),
        (r"s/$/\tquill-desk/", host),
        (r"s/\(one\)/\1quill-desk/", host),
        (r"s/~/\/home\/adalove/", home),
    ] {
        for program in ["sed -i", "perl -pi -e"] {
            world.refuses(
                &format!("{program} '{script}' tracked && git commit -am x && git push"),
                says,
            );
        }
    }
    let then = "> new && git add new && git commit -m x";
    for writes in [
        "perl -pe 's/(one)/$1quill-desk/' tracked",
        "awk '{print \"one\\tquill-desk\"}' tracked",
        "sed -e 'a\\' -e 'on quill-desk' tracked",
        "printf 'one\\n\\tquill-desk\\n'",
        "printf 'on %b' 'one\\tquill-desk'",
        "echo -e 'one\\tquill-desk'",
    ] {
        world.refuses(&format!("{writes} {then}"), host);
    }
    for script in [r"s/one/\x2fhome\x2fadalove/", "1r other"] {
        world.is_not_looked_through(&format!(
            "sed -i '{script}' tracked && git commit -am x && git push"
        ));
    }
}

#[test]
fn a_command_in_a_heredoc_the_shell_fills_in_is_read_by_what_it_writes() {
    let world = World::new();
    let sent_with = |ends: &str, line: &str| {
        [
            format!("gh pr create --title a --body \"$(cat <<{ends}\n{line}\nEOF\n)\""),
            format!("gh issue comment 5 -F - <<{ends}\n{line}\nEOF"),
            format!("cat > new <<{ends}\n{line}\nEOF\ngh issue comment 5 -F new"),
        ]
    };
    for passes in [
        "see $(cat /home/adalove/body.md)",
        "see `cat /home/adalove/body.md`",
        "on $(date +%F)",
    ] {
        let [body, input, _] = sent_with("EOF", passes);
        world.passes(&body);
        world.passes(&input);
    }
    for command in sent_with("EOF", "see $(echo on quill-desk)") {
        world.refuses(&command, "\"quill-desk\" in ");
    }
    for command in sent_with("EOF", "see $(git log -1 --format=%B)") {
        world.is_not_looked_through(&command);
    }
    for (ends, literal) in [
        ("'EOF'", "see $(ls /home/adalove/x)"),
        ("'EOF'", "see `ls /home/adalove/x`"),
        ("EOF", "see \\$(ls /home/adalove/x)"),
    ] {
        for command in sent_with(ends, literal) {
            world.refuses(&command, "\"/home/adalove\" in ");
        }
    }
    let [_, input, _] = sent_with("EOF", "see $at");
    world.refuses(&format!("at=/home/adalove; {input}"), "\"/home/adalove\"");
}
