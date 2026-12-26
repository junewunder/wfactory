#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Output;

use serde_json::Value;
use test_services::command_in_world;

const SECRET_OF_A_BODY: &str = "marmalade";

struct World(tempfile::TempDir);

impl World {
    fn new() -> World {
        let world = World(tempfile::tempdir().unwrap());
        std::fs::create_dir(world.repo()).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        world.put("src/kept.rs", "one\n");
        world.put("src/old.rs", "two\n");
        world.commit();
        world.git(&["rm", "-q", "src/old.rs"]);
        world.commit();
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.at("repo")
    }

    fn notes(&self) -> PathBuf {
        let name = lane_folder(&self.repo().to_string_lossy());
        self.at("config/projects").join(name).join("memory")
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.repo().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn note(&self, file: &str, kind: &str, body: &str) {
        std::fs::create_dir_all(self.notes()).unwrap();
        let title = format!("Title of {file}");
        let text = format!(
            "---\nname: {title}\ndescription: {SECRET_OF_A_BODY}\nmetadata:\n  node_type: memory\n  type: {kind}\n---\n\n{body}\n"
        );
        std::fs::write(self.notes().join(file), text).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let ran = command_in_world("git", self.0.path())
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .current_dir(self.repo())
            .output()
            .unwrap();
        assert!(ran.status.success(), "{args:?}: {ran:?}");
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "a change"]);
    }

    fn guides(&self, args: &[&str]) -> Output {
        command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.0.path())
            .arg("guides")
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.at("home-of-ann"))
            .env("CLAUDE_CONFIG_DIR", self.at("config"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("HOOK_GUIDES", "1")
            .output()
            .unwrap()
    }

    fn says(&self, args: &[&str]) -> String {
        let ran = self.guides(args);
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap()
    }

    fn refuses(&self, args: &[&str]) -> String {
        let ran = self.guides(args);
        assert!(!ran.status.success(), "{args:?}: {ran:?}");
        String::from_utf8(ran.stderr).unwrap()
    }

    fn drafted(&self, name: &str) -> String {
        std::fs::read_to_string(self.repo().join("guides").join(name)).unwrap()
    }

    fn every_note(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let files = self.notes().read_dir().unwrap();
        files
            .map(|file| file.unwrap().path())
            .map(|file| (file.clone(), std::fs::read(file).unwrap()))
            .collect()
    }
}

fn lane_folder(path: &str) -> String {
    path.replace(|letter: char| !letter.is_ascii_alphanumeric(), "-")
}

#[test]
fn each_note_is_listed_under_its_own_sort_by_its_title_and_never_its_body() {
    let world = World::new();
    world.note("kept.md", "project", "Mind `src/kept.rs`, marmalade.");
    world.note("gone.md", "project", "Mind `src/old.rs`, marmalade.");
    world.note("person.md", "user", "Likes `src/kept.rs` and marmalade.");
    world.note("plan.md", "project", "The marmalade task is finished.");
    std::fs::write(world.notes().join("MEMORY.md"), "- [a](kept.md) marmalade").unwrap();
    let before = world.every_note();

    let listed = world.says(&["from-notes"]);
    assert_eq!(
        listed.trim_end(),
        "Name a file or folder of this checkout or a command, so a guide could have a cue:\n  \
         Title of kept.md (kept.md)\n\
         Name a path that is gone:\n  \
         Title of gone.md (gone.md)\n\
         Marked as being about the person:\n  \
         Title of person.md (person.md)\n\
         None of these:\n  \
         Title of plan.md (plan.md)"
    );
    let json = world.says(&["from-notes", "--json"]);
    assert!(!json.contains(SECRET_OF_A_BODY), "{json}");
    let json: Value = serde_json::from_str(&json).unwrap();
    let sorts: Vec<&str> = json["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| note["sort"].as_str().unwrap())
        .collect();
    assert_eq!(
        sorts,
        [
            "names_a_path_that_is_gone",
            "could_have_a_cue",
            "about_the_person",
            "none_of_these"
        ]
    );
    assert_eq!(world.every_note(), before);
}

#[test]
fn a_long_note_is_drafted_whole_with_its_cue_and_fails_the_check_for_its_length_alone() {
    let world = World::new();
    let words: Vec<String> = (0..497).map(|number| format!("w{number}")).collect();
    let body = format!("`src/kept.rs` `git gc`\n{}", words.join(" "));
    world.note("a_long note.md", "project", &body);
    let before = world.every_note();
    world.says(&["from-notes", "--draft", "a_long note.md"]);
    assert_eq!(
        world.drafted("a-long-note.md"),
        format!(
            "+++\ncue = \"This work may change src/kept.rs or run git gc.\"\ncommands = [\"git gc\"]\npaths = [\"src/kept.rs\"]\n+++\n\n{body}\n"
        )
    );
    let refused = world.refuses(&["check"]);
    assert!(
        refused.contains("guides/a-long-note.md: its body has 500 words: write 1 to 200"),
        "{refused}"
    );
    assert_eq!(refused.matches("guides/a-long-note.md").count(), 1);
    assert_eq!(world.every_note(), before);

    let again = world.refuses(&["from-notes", "--draft", "a_long note"]);
    assert!(again.contains("already there"), "{again}");
}

#[test]
fn private_lines_are_marked_and_the_check_refuses_them_with_the_mark_and_without_it() {
    let world = World::new();
    let machine = String::from_utf8(
        command_in_world("uname", world.0.path())
            .arg("-n")
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let machine = machine.trim();
    let private = [
        String::from("It is in /home/ann/work."),
        String::from("Ask ann@mail.example.co first."),
        format!("Only {machine} has it."),
    ];
    let body = format!("Mind `src/kept.rs`.\n{}", private.join("\n"));
    world.note("private.md", "project", &body);
    world.says(&["from-notes", "--draft", "private"]);

    let draft = world.drafted("private.md");
    let mark = "guides from-notes marked this line:";
    for (line, what) in private.iter().zip([
        "a home directory path",
        "an email address",
        "this machine's name",
    ]) {
        assert!(
            draft.contains(&format!("\n{line} <!-- {mark} {what} -->\n")),
            "{draft}"
        );
    }
    assert_eq!(draft.matches(mark).count(), 3, "{draft}");
    let refused = world.refuses(&["check"]);
    assert_eq!(refused.matches("is marked as holding").count(), 3);

    let unmarked: Vec<&str> = draft
        .lines()
        .map(|line| line.split(" <!--").next().unwrap())
        .collect();
    world.put("guides/private.md", &unmarked.join("\n"));
    let refused = world.refuses(&["check"]);
    assert!(refused.contains("holds a home directory path"), "{refused}");
    assert!(refused.contains("holds an email address"), "{refused}");
    assert!(!refused.contains("/home/ann"), "{refused}");

    let clean: Vec<&str> = draft.lines().filter(|line| !line.contains(mark)).collect();
    world.put("guides/private.md", &clean.join("\n"));
    world.says(&["check"]);
}

#[test]
fn with_no_folder_of_notes_it_says_where_it_looked() {
    let world = World::new();
    let looked_in = world.notes().display().to_string();
    let listed = world.says(&["from-notes"]);
    assert!(listed.contains(&looked_in), "{listed}");
    let refused = world.refuses(&["from-notes", "--draft", "any"]);
    assert!(refused.contains(&looked_in), "{refused}");
    assert!(!world.repo().join("guides").exists());

    world.note("one.md", "project", "Done.");
    let refused = world.refuses(&["from-notes", "--draft", "any"]);
    assert!(
        refused.contains("no note here is called \"any\""),
        "{refused}"
    );
}
