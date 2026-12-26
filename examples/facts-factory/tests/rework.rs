#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const DAY: i64 = 24 * 60 * 60;
const TRACE: &str = "git-trace";

struct World {
    dir: tempfile::TempDir,
    now: i64,
}

fn numbered(word: &str, lines: std::ops::Range<usize>) -> String {
    lines.fold(String::new(), |mut text, n| {
        writeln!(text, "{word} {n};").unwrap();
        text
    })
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
            now: std::time::UNIX_EPOCH.elapsed().unwrap().as_secs() as i64,
        };
        world.git(0, &["init", "-q", "-b", "main"]);
        world
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn git_command(&self, days_ago: i64) -> Command {
        let date = format!("{} +0000", self.now - days_ago * DAY);
        let mut git = Command::new("git");
        git.current_dir(self.root())
            .args(["-c", "user.name=a", "-c", "user.email=a@example.invalid"])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date);
        git
    }

    fn git(&self, days_ago: i64, args: &[&str]) {
        let output = self.git_command(days_ago).args(args).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn commit(&self, days_ago: i64, title: &str) {
        self.git(days_ago, &["add", "-A", "--", ":!state", ":!git-trace"]);
        self.git(days_ago, &["commit", "-q", "--allow-empty", "-m", title]);
    }

    fn lands(&self, days_ago: i64, title: &str, files: &[(&str, &str)]) {
        for (path, text) in files {
            self.write(path, text);
        }
        self.commit(days_ago, title);
    }

    fn says(&self, more: &[&str]) -> String {
        let output = command_in_world(env!("CARGO_BIN_EXE_facts-factory"), self.root())
            .args(["facts", "rework"])
            .args(more)
            .current_dir(self.root())
            .env("WF_STATE_DIR", self.root().join("state"))
            .env("HOME", self.root())
            .env("GIT_TRACE", self.root().join(TRACE))
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn shown(&self, more: &[&str]) -> Value {
        serde_json::from_str(&self.says(&[&["--json"], more].concat())).unwrap()
    }

    fn git_runs(&self, more: &[&str]) -> usize {
        let trace = self.root().join(TRACE);
        std::fs::remove_file(&trace).ok();
        self.says(more);
        let trace = std::fs::read_to_string(trace).unwrap();
        trace.matches("trace: built-in: git").count()
    }
}

fn counts(shown: &Value, title: &str) -> (u64, u64) {
    let changes = shown["changes"].as_array().unwrap();
    let change = changes
        .iter()
        .find(|change| change["title"] == title)
        .unwrap_or_else(|| panic!("no {title} in {shown}"));
    (
        change["rewritten"].as_u64().unwrap(),
        change["added"].as_u64().unwrap(),
    )
}

fn titles(list: &Value) -> Vec<&str> {
    let list = list.as_array().unwrap();
    list.iter()
        .map(|change| change["title"].as_str().unwrap())
        .collect()
}

#[test]
fn a_line_replaced_within_the_period_is_counted_and_the_change_that_did_it_is_named() {
    let world = World::new();
    let ten = numbered("one", 0..10);
    world.lands(50, "Add one", &[("src/a/one.rs", &ten)]);
    world.lands(49, "Add two", &[("lib/two.rs", &numbered("two", 0..30))]);
    let fixed = ten.replace("one 3;", "one three;").replace("one 7;\n", "");
    world.lands(45, "Mend one", &[("src/a/one.rs", &fixed)]);
    let late = fixed.replace("one 0;", "one zero;");
    world.lands(30, "Mend one late", &[("src/a/one.rs", &late)]);

    let shown = world.shown(&[]);
    assert_eq!(counts(&shown, "Add one"), (2, 10));
    assert_eq!(counts(&shown, "Add two"), (0, 30));
    assert_eq!(counts(&shown, "Mend one"), (0, 1));
    let first = &shown["changes"][0];
    assert_eq!(first["title"], "Add one");
    assert_eq!(first["share"], json!(0.2));
    assert_eq!(titles(&first["rewritten_by"]), ["Mend one"]);
    assert_eq!(first["rewritten_by"][0]["lines"], 2);
    assert_eq!(
        (&shown["all"]["rewritten"], &shown["all"]["added"]),
        (&json!(2), &json!(42))
    );
    assert_eq!(shown["parts"][0]["part"], "src/a");
    assert_eq!(shown["parts"][0]["rewritten"], 2);

    assert_eq!(
        counts(&world.shown(&["--within", "25d"]), "Add one"),
        (3, 10)
    );
    assert_eq!(
        counts(&world.shown(&["--within", "3d"]), "Add one"),
        (0, 10)
    );

    let words = world.says(&[]);
    for said in [
        "2 of the 42 lines added by the 4 changes old enough to judge were rewritten within 14 days: 4%",
        "  by Mend one",
        "not that anyone was at fault",
    ] {
        assert!(words.contains(said), "no {said:?} in {words}");
    }
}

#[test]
fn a_line_that_moved_or_was_only_indented_anew_still_belongs_to_the_change_that_wrote_it() {
    let world = World::new();
    let (one, two) = (numbered("one", 0..20), numbered("two", 0..20));
    let block = format!("fn f() {{\n{one}}}\n\n");
    world.lands(
        50,
        "Add it",
        &[("old/one.rs", &block), ("old/deep/two.rs", &two)],
    );
    world.git(48, &["mv", "old", "new"]);
    world.commit(48, "Rename the directory");
    let indented: String = one.lines().map(|line| format!("    {line}\n")).collect();
    let block = format!("fn f() {{\n{indented}}}\n\n");
    world.lands(47, "Indent", &[("new/one.rs", &block)]);
    std::fs::remove_file(world.root().join("new/one.rs")).unwrap();
    let (first, second) = (numbered("two", 0..10), numbered("two", 10..20));
    let parts = [
        ("new/deep/two.rs", first),
        ("src/half.rs", format!("// half of it\n{second}")),
        ("src/all.rs", format!("{}{block}", numbered("other", 0..60))),
    ];
    let parts = parts.each_ref().map(|(path, text)| (*path, text.as_str()));
    world.lands(46, "Split the files", &parts);

    let shown = world.shown(&[]);
    assert_eq!(counts(&shown, "Add it"), (0, 41));
    assert_eq!(counts(&shown, "Rename the directory"), (0, 0));
    assert_eq!(counts(&shown, "Indent"), (0, 0));
    assert_eq!(counts(&shown, "Split the files"), (0, 61));

    std::fs::remove_file(world.root().join("src/half.rs")).unwrap();
    world.commit(45, "Remove half");
    let shown = world.shown(&[]);
    assert_eq!(counts(&shown, "Add it"), (10, 41));
    assert_eq!(counts(&shown, "Split the files"), (1, 61));
}

#[test]
fn what_a_branch_rewrote_before_its_merge_is_not_seen_and_a_merge_is_one_change() {
    let world = World::new();
    world.lands(55, "Begin", &[("base.rs", "base;\n")]);
    world.git(54, &["checkout", "-q", "-b", "work"]);
    world.lands(54, "Try", &[("work.rs", &numbered("wrong", 0..10))]);
    world.lands(53, "Follow up", &[("work.rs", &numbered("right", 0..5))]);
    world.git(53, &["checkout", "-q", "main"]);
    world.lands(52, "Meanwhile", &[("base.rs", "base;\nmore;\n")]);
    let merged = "Merge pull request #7 from a/work\n\nAdd the work";
    world.git(51, &["merge", "-q", "--no-ff", "-m", merged, "work"]);

    let shown = world.shown(&[]);
    assert_eq!(counts(&shown, "Add the work (#7)"), (0, 5));
    let mut every = titles(&shown["changes"]);
    every.sort_unstable();
    assert_eq!(every, ["Add the work (#7)", "Begin", "Meanwhile"]);
    assert_eq!(shown["all"]["rewritten"], 0);
}

#[test]
fn a_full_revert_is_all_of_the_change_whatever_its_message_says() {
    let world = World::new();
    let before = "fn a() {\n    start();\n    return done;\n}\n\nfn b() {\n    start();\n}\n";
    let after = "fn a() {\n    start();\n    twice();\n    return done;\n}\n\nfn a() {\n    start();\n    return done;\n}\n\nfn c() {\n    return done;\n}\n";
    let other = "start();\nkept;\n";
    world.lands(58, "Begin", &[("a.rs", before), ("b.rs", other)]);
    world.lands(
        50,
        "Change it",
        &[("a.rs", after), ("b.rs", "kept;\n"), ("c.rs", "new;\n")],
    );
    std::fs::remove_file(world.root().join("c.rs")).unwrap();
    world.lands(49, "Tidy a little", &[("a.rs", before), ("b.rs", other)]);

    let shown = world.shown(&[]);
    assert_eq!(shown["changes"][0]["title"], "Change it");
    assert_eq!(shown["changes"][0]["share"], json!(1.0));
    assert_eq!(
        counts(&shown, "Begin"),
        (2, 7),
        "fn b and one start() were removed: {shown}"
    );
}

#[test]
fn a_full_revert_is_all_of_the_change_when_git_keeps_another_of_several_equal_lines() {
    let world = World::new();
    let before = "alpha;\nshared;\n";
    let after = "shared;\nx;\nalpha;\ny;\nshared;\nz;\n";
    world.lands(58, "Begin", &[("a.rs", before)]);
    world.lands(50, "Change it", &[("a.rs", after)]);
    world.lands(49, "Put it back", &[("a.rs", before)]);
    let shown = world.shown(&[]);
    assert_eq!(counts(&shown, "Change it"), (4, 4));
    assert_eq!(shown["changes"][0]["share"], json!(1.0));
    assert_eq!(counts(&shown, "Begin"), (0, 2));

    world.lands(48, "Empty it", &[("a.rs", "")]);
    let shown = world.shown(&[]);
    assert_eq!(counts(&shown, "Change it"), (4, 4));
    assert_eq!(counts(&shown, "Begin"), (2, 2));
}

#[test]
fn a_full_revert_charges_only_the_change_however_its_equal_lines_are_ordered() {
    const FILES: usize = 400;
    let mut state = 1_u32;
    let mut below = |end: usize| {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (state >> 16) as usize % end
    };
    let mut shuffled = |file: usize| {
        (0..=below(9)).fold(String::new(), |mut text, _| {
            writeln!(text, "file {file} line {};", below(4)).unwrap();
            text
        })
    };
    let world = World::new();
    let texts: Vec<[String; 3]> = (0..FILES)
        .map(|file| [(); 3].map(|()| shuffled(file)))
        .collect();
    let lands = |days_ago, title: &str, nth: usize| {
        for (file, texts) in texts.iter().enumerate() {
            world.write(&format!("{file}.rs"), &texts[nth]);
        }
        world.commit(days_ago, title);
    };
    lands(55, "Begin", 0);
    lands(54, "Go on", 1);
    lands(53, "Change it", 2);
    let changed = world.shown(&[]);
    lands(52, "Put it back", 1);
    let shown = world.shown(&[]);

    let (rewritten, added) = counts(&shown, "Change it");
    assert!(added > 100, "{shown}");
    assert_eq!(rewritten, added);
    for title in ["Begin", "Go on"] {
        assert_eq!(counts(&shown, title), counts(&changed, title), "{title}");
    }
}

#[test]
fn a_full_revert_is_all_of_the_change_when_git_pairs_other_files_as_renamed() {
    let ten = numbered("one", 0..10);
    for (first, second) in [("b.rs", "c.rs"), ("x/a.rs", "b.rs"), ("b.rs", "x/a.rs")] {
        for (more, less) in [("", ""), ("more;\n", ""), ("", "more;\n")] {
            let world = World::new();
            let (one, two) = (format!("{ten}{more}"), format!("{ten}{less}"));
            world.lands(58, "Begin", &[("a.rs", &ten)]);
            std::fs::remove_file(world.root().join("a.rs")).unwrap();
            world.lands(50, "Change it", &[(first, &one), (second, &two)]);
            for path in [first, second] {
                std::fs::remove_file(world.root().join(path)).unwrap();
            }
            world.lands(49, "Put it back", &[("a.rs", &ten)]);
            let shown = world.shown(&[]);
            let (rewritten, added) = counts(&shown, "Change it");
            assert_eq!(rewritten, added, "{first} {second}: {shown}");
            assert_eq!(counts(&shown, "Begin"), (0, 10), "{first} {second}");
        }
    }
}

#[test]
fn a_file_planned_to_go_is_left_out_by_its_glob() {
    let world = World::new();
    let made = numbered("made", 0..10);
    let files = [("made/deep/a.txt", made.as_str()), ("a.rs", "by hand;\n")];
    world.lands(50, "Generate", &files);
    world.lands(
        49,
        "Generate again",
        &[("made/deep/a.txt", &numbered("anew", 0..10))],
    );
    assert_eq!(counts(&world.shown(&[]), "Generate"), (10, 11));
    let shown = world.shown(&["--leave-out", "made/**"]);
    assert_eq!(counts(&shown, "Generate"), (0, 1));
    assert_eq!(counts(&shown, "Generate again"), (0, 0));
}

#[test]
fn a_change_younger_than_the_period_is_too_early_to_say_and_in_no_share() {
    let world = World::new();
    world.lands(20, "Old enough", &[("a.rs", &numbered("a", 0..4))]);
    world.lands(13, "Young", &[("b.rs", &numbered("b", 0..4))]);
    world.lands(1, "Younger", &[("b.rs", "")]);
    let shown = world.shown(&[]);
    assert_eq!(titles(&shown["changes"]), ["Old enough"]);
    assert_eq!(titles(&shown["too_early_to_say"]), ["Younger", "Young"]);
    assert_eq!(shown["all"]["added"], 4);
    assert_eq!(shown["all"]["rewritten"], 0);
    assert!(
        world
            .says(&[])
            .contains("Too early to say, younger than 14 days")
    );
}

#[test]
fn names_git_quotes_binary_files_and_the_settings_of_a_person_are_read_past() {
    let world = World::new();
    for (name, value) in [
        ("diff.noprefix", "true"),
        ("diff.mnemonicPrefix", "true"),
        ("color.ui", "always"),
        ("diff.external", "false"),
        ("diff.interHunkContext", "9"),
        ("log.showSignature", "true"),
        ("log.showRoot", "false"),
    ] {
        world.git(0, &["config", name, value]);
    }
    let text = numbered("-- a/x", 0..6);
    let odd = "odd \"name\"\tö b/x.rs";
    world.lands(
        50,
        "Add",
        &[(odd, &text), ("bin", "a\0b\n"), ("end", "last")],
    );
    world.git(49, &["mv", odd, "plain name.rs"]);
    world.lands(49, "Move", &[("bin", "a\0c\n"), ("end", "last\n")]);
    let less = text.replace("-- a/x 2;\n", "");
    world.lands(48, "Shorten", &[("plain name.rs", &less)]);
    let shown = world.shown(&[]);
    assert_eq!(counts(&shown, "Add"), (1, 7));
    assert_eq!(counts(&shown, "Move"), (0, 0));
}

#[test]
fn a_change_from_before_the_period_looked_at_is_neither_listed_nor_charged() {
    let world = World::new();
    world.lands(70, "Before", &[("a.rs", &numbered("a", 0..9))]);
    world.lands(59, "Within", &[("a.rs", &numbered("b", 0..3))]);
    let shown = world.shown(&[]);
    assert_eq!(titles(&shown["changes"]), ["Within"]);
    assert_eq!(shown["all"]["rewritten"], 0);
}

#[test]
fn what_the_first_commit_of_a_shallow_clone_holds_is_not_taken_as_added_by_it() {
    let world = World::new();
    world.lands(50, "Begin", &[("a.rs", &numbered("a", 0..9))]);
    world.lands(49, "Cut here", &[("b.rs", "b;\n")]);
    world.lands(48, "Shorten", &[("a.rs", &numbered("a", 0..5))]);
    let from = format!("file://{}", world.root().display());
    let clone = World {
        dir: tempfile::tempdir().unwrap(),
        now: world.now,
    };
    clone.git(0, &["clone", "-q", "--depth", "2", &from, "."]);
    let shown = clone.shown(&[]);
    assert_eq!(shown["of"], "origin/main");
    assert_eq!(shown["history_is_cut_short"], true);
    assert_eq!(titles(&shown["changes"]), ["Shorten"]);
    assert!(clone.says(&[]).contains("git fetch --unshallow"));
}

#[test]
fn a_history_of_thousands_of_changes_takes_as_many_runs_of_git_as_a_short_one() {
    const CHANGES: usize = 3_000;
    let short = World::new();
    short.lands(50, "Only one", &[("a.rs", "a;\n")]);

    let long = World::new();
    let mut stream = String::new();
    for n in 0..CHANGES {
        let title = format!("Change {n}");
        let text = numbered(&format!("line of {n}"), 0..3);
        let at = long.now - 50 * DAY + i64::try_from(n).unwrap();
        write!(
            stream,
            "commit refs/heads/main\ncommitter a <a@example.invalid> {at} +0000\ndata {}\n{title}\nM 100644 inline src/{}.rs\ndata {}\n{text}\n",
            title.len(),
            n % 100,
            text.len()
        )
        .unwrap();
    }
    let mut import = long
        .git_command(0)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = import.stdin.take().unwrap();
    stdin.write_all(stream.as_bytes()).unwrap();
    drop(stdin);
    assert!(import.wait().unwrap().success());

    assert_eq!(long.git_runs(&[]), short.git_runs(&[]));
    let shown = long.shown(&[]);
    assert_eq!(shown["changes"].as_array().unwrap().len(), CHANGES);
    assert_eq!(shown["all"]["added"], 3 * CHANGES);
    assert_eq!(shown["all"]["rewritten"], 3 * (CHANGES - 100));
}
