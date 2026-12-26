#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::Output;

use serde_json::{Value, json};
use test_services::command_in_world;

const GREET: &str = "guides/greet.md";

struct World {
    dir: tempfile::TempDir,
}

fn guide(paths: &str) -> String {
    format!("+++\ncue = \"This greets.\"\npaths = [\"{paths}\"]\n+++\nGreet.\n")
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.repo()).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        world.put(GREET, &guide("src/**"));
        world.put("apps/a/guides/part.md", &guide("lib/**"));
        for file in ["src/a.rs", "src/b.rs", "apps/a/lib/c.rs", "docs/d.md"] {
            world.put(file, &format!("{file}\n"));
        }
        world.commit();
        world.git(&["checkout", "-q", "-b", "work"]);
        world
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.repo().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let ran = command_in_world("git", self.dir.path())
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

    fn runs(&self, folder: &str, args: &[&str]) -> Output {
        command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path())
            .args(["guides", "for"])
            .args(args)
            .current_dir(self.repo().join(folder))
            .env("HOME", self.dir.path())
            .env("WF_STATE_DIR", self.dir.path().join("state"))
            .env("HOOK_GUIDES", "1")
            .output()
            .unwrap()
    }

    fn answers(&self, folder: &str, args: &[&str]) -> Value {
        let ran = self.runs(folder, &[args, &["--json"]].concat());
        assert!(ran.status.success(), "{args:?}: {ran:?}");
        serde_json::from_slice(&ran.stdout).unwrap()
    }

    fn changed(&self) -> Value {
        self.answers("", &["--changed"])
    }
}

fn each(answer: &Value) -> Value {
    let guides = answer["guides"].as_array().unwrap();
    guides
        .iter()
        .map(|it| json!([it["file"], it["covers"], it["own_text_changed"]]))
        .collect()
}

#[test]
fn files_and_folders_bring_the_guides_about_them_from_any_folder_and_need_not_exist() {
    let world = World::new();
    let part = "apps/a/guides/part.md";
    for (folder, args, expected) in [
        (
            "",
            &["src/a.rs", "docs/d.md"][..],
            json!([[GREET, ["src/a.rs"], {}]]),
        ),
        (
            "apps/a",
            &["lib/new/e.rs", "../../src/a.rs"],
            json!([
                [part, ["apps/a/lib/new/e.rs"], {}],
                [GREET, ["src/a.rs"], {}]
            ]),
        ),
        ("", &["src"], json!([[GREET, ["src/a.rs", "src/b.rs"], {}]])),
        ("", &["docs/d.md"], json!([])),
    ] {
        assert_eq!(
            each(&world.answers(folder, args)),
            expected,
            "{folder} {args:?}"
        );
    }
    let shown = String::from_utf8(world.runs("", &["src/a.rs"]).stdout).unwrap();
    assert_eq!(
        shown,
        format!("{GREET}\n  This greets.\n  covers: src/a.rs\n")
    );
    for refused in [&[][..], &["src/a.rs", "--changed"], &["../elsewhere.rs"]] {
        assert!(!world.runs("", refused).status.success(), "{refused:?}");
    }
}

#[test]
fn changed_is_all_since_the_branch_left_main_with_uncommitted_work_and_nothing_main_did() {
    let world = World::new();
    assert_eq!(world.changed()["files"], json!([]));
    world.put("src/a.rs", "committed\n");
    world.commit();
    world.git(&["checkout", "-q", "main"]);
    world.put("apps/a/lib/c.rs", "by another\n");
    world.commit();
    world.git(&["checkout", "-q", "work"]);
    world.put("src/staged.rs", "");
    world.git(&["add", "-A"]);
    world.put("src/b.rs", "unstaged\n");
    world.put("src/un tracked.rs", "");
    world.put(".gitignore", "*.out\n");
    world.put("src/ignored.out", "");
    let covers = ["src/a.rs", "src/b.rs", "src/staged.rs", "src/un tracked.rs"];
    assert_eq!(each(&world.changed()), json!([[GREET, covers, {}]]));
}

#[test]
fn a_renamed_file_counts_under_both_its_names() {
    let world = World::new();
    world.git(&["config", "diff.renames", "copies"]);
    world.git(&["mv", "src/a.rs", "apps/a/lib/a.rs"]);
    let expected = json!([
        ["apps/a/guides/part.md", ["apps/a/lib/a.rs"], {}],
        [GREET, ["src/a.rs"], {}],
    ]);
    assert_eq!(each(&world.changed()), expected);
    world.commit();
    assert_eq!(each(&world.changed()), expected);
}

#[test]
fn a_guide_that_changed_is_judged_also_as_it_was_and_shown_as_changed() {
    let world = World::new();
    world.put("src/a.rs", "changed\n");
    let greet = |change: &str| json!([[GREET, ["src/a.rs"], { GREET: change }]]);
    for text in [guide("docs/**"), String::from("no guide at all")] {
        world.put(GREET, &text);
        assert_eq!(each(&world.changed()), greet("edited"), "{text}");
    }
    let shown = String::from_utf8(world.runs("", &["--changed"]).stdout).unwrap();
    assert!(
        shown.contains(&format!("  itself changed: {GREET} was edited\n")),
        "{shown}"
    );
    assert!(shown.contains("guides check says what"), "{shown}");
    std::fs::remove_file(world.repo().join(GREET)).unwrap();
    assert_eq!(each(&world.changed()), greet("removed"));
}

#[test]
fn a_guide_whose_document_changed_or_went_is_shown_as_changed() {
    let world = World::new();
    let from = "+++\ncue = \"a\"\npaths = [\"src/**\"]\nfrom = \"docs/d.md\"\n+++\n";
    world.git(&["checkout", "-q", "main"]);
    world.put(GREET, from);
    world.commit();
    world.git(&["checkout", "-q", "-B", "work"]);
    world.put("src/a.rs", "changed\n");
    let greet = |change: &str| json!([[GREET, ["src/a.rs"], { "docs/d.md": change }]]);
    world.put("docs/d.md", "Rewritten.\n");
    assert_eq!(each(&world.changed()), greet("edited"));
    std::fs::remove_file(world.repo().join("docs/d.md")).unwrap();
    assert_eq!(each(&world.changed()), greet("removed"));
}
