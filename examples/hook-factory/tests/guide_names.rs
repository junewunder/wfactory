#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::Value;
use test_services::command_in_world;

struct World(tempfile::TempDir);

impl World {
    fn of(files: &[(&str, &str)]) -> World {
        let world = World(tempfile::tempdir().unwrap());
        std::fs::create_dir(world.repo()).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        for (file, text) in files {
            world.put(file, text);
        }
        world.commit();
        world
    }

    fn repo(&self) -> PathBuf {
        self.0.path().canonicalize().unwrap().join("repo")
    }

    fn put(&self, file: &str, text: &str) {
        let file = self.repo().join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn says(&self, body: &str) {
        self.put("guides/top.md", &guide("", body));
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
        self.git(&["commit", "-q", "--allow-empty", "-m", "a change"]);
    }

    fn check_in(&self, repo: &Path, more: &[&str]) -> Output {
        command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.0.path())
            .args(["guides", "check"])
            .args(more)
            .current_dir(repo)
            .env("HOME", self.0.path())
            .env("WF_STATE_DIR", self.0.path().join("state"))
            .env("HOOK_GUIDES", "1")
            .output()
            .unwrap()
    }

    fn passes_with(&self, more: &[&str]) -> Value {
        let more = [more, &["--json"]].concat();
        let checked = self.check_in(&self.repo(), &more);
        assert!(checked.status.success(), "{checked:?}");
        serde_json::from_slice(&checked.stdout).unwrap()
    }

    fn unsure(&self) -> Vec<String> {
        let passed = self.passes_with(&[]);
        assert_eq!(passed["history_checked"], true);
        let unsure = passed["unsure"].as_array().unwrap();
        unsure
            .iter()
            .map(|it| it["name"].as_str().unwrap().to_owned())
            .collect()
    }

    fn fails_with(&self, more: &[&str]) -> String {
        let checked = self.check_in(&self.repo(), more);
        assert!(!checked.status.success(), "{checked:?}");
        String::from_utf8(checked.stderr).unwrap()
    }

    fn fails(&self, says: &str) {
        let said = self.fails_with(&[]);
        assert!(said.contains(says), "{says}: {said}");
    }
}

fn guide(front: &str, body: &str) -> String {
    format!("+++\ncue = \"When it applies.\"\npaths = [\"src/**\"]\n{front}\n+++\n{body}\n")
}

#[test]
fn a_path_that_moved_fails_with_the_new_one_before_and_after_the_commit() {
    let world = World::of(&[
        ("guides/top.md", &guide("", "See `src/old.rs:3`.")),
        ("src/old.rs", "one\ntwo\nthree\n"),
        ("src/part/a.rs", "four\nfive\nsix\n"),
    ]);
    assert!(world.unsure().is_empty());
    world.git(&["mv", "src/old.rs", "src/new.rs"]);
    world.fails("guides/top.md: `src/old.rs`: it was moved to src/new.rs by a change not yet committed: name that");
    world.commit();
    world.fails("`src/old.rs`: it was moved to src/new.rs in commit ");
    world.git(&["mv", "src/new.rs", "src/newest.rs"]);
    world.commit();
    world.fails("`src/old.rs`: it was moved to src/newest.rs in commit ");

    world.git(&["mv", "src/part", "src/whole"]);
    world.commit();
    world.says("Mind `src/part/**`.");
    world.fails("`src/part`: it was moved to src/whole in commit ");

    world.git(&["rm", "-q", "src/newest.rs"]);
    world.commit();
    world.says("Run `cat src/newest.rs`.");
    world.fails("`src/newest.rs`: it was removed in commit ");
}

#[test]
fn a_file_moved_on_a_branch_is_found_past_the_merge() {
    let world = World::of(&[
        ("guides/top.md", &guide("", "See `src/old.rs`.")),
        ("src/old.rs", "one\ntwo\nthree\n"),
    ]);
    world.git(&["checkout", "-q", "-b", "side"]);
    world.git(&["mv", "src/old.rs", "src/new.rs"]);
    world.commit();
    world.git(&["checkout", "-q", "main"]);
    world.put("src/other.rs", "");
    world.commit();
    world.git(&["merge", "-q", "--no-edit", "side"]);
    world.fails("`src/old.rs`: it was moved to src/new.rs in commit ");
}

#[test]
fn a_name_git_never_held_or_now_ignores_is_unsure_and_passes() {
    let world = World::of(&[
        ("guides/top.md", &guide("", "It writes `out/report.json`.")),
        ("src/a.rs", ""),
        ("kept/state.json", "{}"),
    ]);
    assert_eq!(world.unsure(), ["`out/report.json`"]);
    world.says(
        "Not `cx.observe`, `wf::Cache`, `--flag`, `src/*.rs`, `a.rs` or `/tmp/x`; `report.json` maybe.",
    );
    assert_eq!(world.unsure(), ["`report.json`"]);

    world.put(".gitignore", "kept/\n");
    world.git(&["rm", "-q", "-r", "kept"]);
    world.commit();
    world.says("It writes `kept/state.json` in `kept/`.");
    assert_eq!(world.unsure(), ["`kept/`", "`kept/state.json`"]);
}

#[test]
fn a_link_to_a_missing_file_fails_and_one_to_elsewhere_does_not() {
    let world = World::of(&[
        (
            "guides/top.md",
            &guide(
                "",
                "[a](../docs/a%20b.md#part) [b](docs/a%20b.md) [c](https://a.example/b) [d](#e) [f](/docs)",
            ),
        ),
        ("docs/a b.md", "A."),
    ]);
    assert!(world.unsure().is_empty());
    world.says("[a](never.md)");
    world.fails("guides/top.md: the link to never.md: no file guides/never.md or never.md is here");
    world.git(&["mv", "docs/a b.md", "docs/c.md"]);
    world.says("[a](../docs/a%20b.md)");
    world.fails("it was moved to docs/c.md");
}

#[test]
fn a_removed_recipe_script_or_verb_fails_and_an_unknown_tools_command_passes() {
    let main = "fn main() { match verb { \"check\" => check(), \"mend\" => mend(), _ => {} } }";
    let world = World::of(&[
        (
            "guides/top.md",
            &guide(
                "",
                "Run `just build`, `cd web && pnpm lint`, `npm run lint`, `cargo xtask check`, `cargo xtask mend`, `just RECIPE`, `just --list`, `pnpm install`, `frobnicate all`.",
            ),
        ),
        ("justfile", "build:\n    true\n"),
        ("web/package.json", r#"{"scripts": {"lint": "true"}}"#),
        (
            ".cargo/config.toml",
            "[alias]\nxtask = \"run -p tasks --\"\n",
        ),
        ("tasks/Cargo.toml", "[package]\nname = \"tasks\"\n"),
        ("tasks/src/main.rs", main),
    ]);
    assert!(world.unsure().is_empty());
    world.put("justfile", "test:\n    true\n");
    world.put("web/package.json", r#"{"scripts": {"test": "true"}}"#);
    world.put("tasks/src/main.rs", &main.replace("\"mend\"", "\"heal\""));
    for committed in [false, true] {
        if committed {
            world.commit();
        }
        let said = world.fails_with(&[]);
        for says in [
            "`just build`: no justfile here has the recipe build",
            "`cd web && pnpm lint`: no package.json here has the script lint",
            "`npm run lint`: no package.json here has the script lint",
            "`cargo xtask mend`: the sources in tasks/ no longer name the xtask verb mend",
        ] {
            assert!(said.contains(says), "{says}: {said}");
        }
        assert_eq!(said.matches("guides/top.md: ").count(), 4, "{said}");
    }

    world.says("Run `pnpm vite` or `cargo xtask fly`.");
    assert_eq!(world.unsure(), ["`cargo xtask fly`", "`pnpm vite`"]);
    world.put("justfile", "import? 'mine.just'\ntest:\n    true\n");
    world.says("Run `just build`.");
    assert_eq!(world.unsure(), ["`just build`"]);
    world.git(&["rm", "-q", "-f", "justfile"]);
    world.fails("`just build`: the recipe build was defined in justfile, and it was removed");
}

#[test]
fn a_recipe_script_or_verb_whose_whole_file_was_removed_in_any_folder_fails() {
    let named = "Run `just build`, `npm run lint`, `pnpm lint` and `cargo xtask mend`.";
    let world = World::of(&[
        ("guides/top.md", &guide("", named)),
        ("AGENTS.md", named),
        ("web/justfile", "[private]\nbuild target:\n    true\n"),
        ("web/package.json", r#"{"scripts": {"lint": "true"}}"#),
        ("crates/xtask/Cargo.toml", "[package]\nname = \"xtask\"\n"),
        ("crates/xtask/src/main.rs", "enum Verb { Mend }"),
    ]);
    assert!(world.unsure().is_empty());
    world.git(&["rm", "-q", "-r", "web", "crates"]);
    let fail = || {
        let said = world.fails_with(&["--instructions"]);
        for file in ["guides/top.md", "AGENTS.md"] {
            for says in [
                "`just build`: the recipe build was defined in web/justfile, and it was removed",
                "`npm run lint`: the script lint was defined in web/package.json, and it was removed",
                "`pnpm lint`: the script lint was defined in web/package.json, and it was removed",
                "`cargo xtask mend`: the xtask verb mend was defined in crates/xtask/Cargo.toml, and it was removed",
            ] {
                let says = format!("{file}: {says}");
                assert!(said.contains(&says), "{says}: {said}");
            }
        }
    };
    fail();
    world.commit();
    fail();
    world.put("justfile", "test:\n    true\n");
    world.put("package.json", "{}");
    world.commit();
    fail();

    let never = "Run `just serve`, `pnpm serve` and `cargo xtask fly`.";
    world.put("AGENTS.md", never);
    world.says(&never.replace("just serve", "just test"));
    let passed = world.passes_with(&["--instructions"]);
    assert_eq!(passed["unsure"].as_array().unwrap().len(), 5, "{passed}");
}

#[test]
fn a_removed_justfile_that_agents_md_leans_on_fails_and_one_that_never_had_the_recipe_does_not() {
    let world = World::of(&[
        ("AGENTS.md", "Run `just build`."),
        ("justfile", "build:\n    true\n"),
    ]);
    world.git(&["rm", "-q", "justfile"]);
    world.commit();
    let said = world.fails_with(&["--instructions"]);
    assert!(
        said.contains("AGENTS.md: `just build`: the recipe build was defined in justfile, and it was removed in commit "),
        "{said}"
    );
    world.says("Run `just serve`.");
    assert_eq!(world.unsure(), ["`just serve`"]);
}

#[test]
fn a_long_document_a_guide_names_is_judged_whole_or_in_the_section_it_names() {
    let long = vec!["word"; 201].join(" ");
    let document = format!(
        "# A\n\nOf a.\n\n## Kept\n\n{long}\n\nSee `src/old.rs` and [b][gone].\n\n## Other\n\nSee `src/other.rs`.\n\n[gone]: gone.md\n"
    );
    let world = World::of(&[
        ("docs/a.md", &document),
        ("docs/gone.md", "B."),
        ("src/old.rs", "one\ntwo\nthree\n"),
        ("src/other.rs", "four\nfive\nsix\n"),
    ]);
    let from = |from: &str| world.put("guides/top.md", &guide(&format!("from = {from:?}"), ""));
    from("docs/a.md");
    assert!(world.unsure().is_empty());
    world.git(&["mv", "src/old.rs", "src/new.rs"]);
    world.git(&["mv", "src/other.rs", "src/another.rs"]);
    world.git(&["rm", "-q", "docs/gone.md"]);
    let old = "docs/a.md: `src/old.rs`: it was moved to src/new.rs";
    let link = "docs/a.md: the link to gone.md: it was removed";
    let other = "docs/a.md: `src/other.rs`: it was moved to src/another.rs";
    for (named, says, does_not_say) in [
        ("docs/a.md", vec![old, link, other], vec![]),
        ("docs/a.md#kept", vec![old, link], vec![other]),
        ("docs/a.md#other", vec![other], vec![old, link]),
    ] {
        from(named);
        let said = world.fails_with(&[]);
        assert!(says.iter().all(|it| said.contains(it)), "{named}: {said}");
        assert!(
            !does_not_say.iter().any(|it| said.contains(it)),
            "{named}: {said}"
        );
    }
}

#[test]
fn a_shallow_clone_says_that_history_was_not_checked() {
    let world = World::of(&[
        ("guides/top.md", &guide("", "See `src/old.rs`.")),
        ("src/old.rs", "one\ntwo\nthree\n"),
    ]);
    world.git(&["mv", "src/old.rs", "src/new.rs"]);
    world.commit();
    let from = format!("file://{}", world.repo().display());
    world.git(&["clone", "-q", "--depth", "1", &from, "../shallow"]);
    let checked = world.check_in(&world.repo().with_file_name("shallow"), &[]);
    assert!(checked.status.success(), "{checked:?}");
    let said = String::from_utf8(checked.stdout).unwrap();
    for says in [
        "History was not checked",
        "guides/top.md: `src/old.rs`: it is not here, and history was not checked",
    ] {
        assert!(said.contains(says), "{says}: {said}");
    }
}

#[test]
fn a_quote_that_left_its_file_fails_and_both_are_named() {
    let quotes = "quotes = [{ file = \"src/a.rs\", words = \"at most ten\" }]";
    let world = World::of(&[
        ("guides/top.md", &guide(quotes, "Mind the limit.")),
        ("src/a.rs", "\"at most\n    ten\""),
    ]);
    assert!(world.unsure().is_empty());
    world.put("src/a.rs", "\"at most twelve\"");
    world.fails("guides/top.md: it quotes \"at most ten\" from src/a.rs: the words are not there");
    world.git(&["checkout", "-q", "src/a.rs"]);
    world.git(&["mv", "src/a.rs", "src/b.rs"]);
    world.fails("it quotes \"at most ten\" from src/a.rs: it was moved to src/b.rs");
}

#[test]
fn instruction_files_are_checked_only_when_asked_for() {
    let world = World::of(&[
        ("guides/top.md", &guide("", "Share.")),
        ("AGENTS.md", "See `src/old.rs`."),
        ("src/old.rs", "one\ntwo\nthree\n"),
    ]);
    assert_eq!(world.passes_with(&["--instructions"])["instructions"], 1);
    world.git(&["mv", "src/old.rs", "src/new.rs"]);
    assert_eq!(world.passes_with(&[])["instructions"], Value::Null);
    let said = world.fails_with(&["--instructions"]);
    assert!(
        said.contains("AGENTS.md: `src/old.rs`: it was moved to src/new.rs"),
        "{said}"
    );
}

#[test]
fn an_instruction_file_may_name_a_recipe_of_another_repository_but_none_that_was_removed() {
    let world = World::of(&[
        ("AGENTS.md", "Run `just build` and `npm run lint`."),
        ("justfile", "build:\n    true\ntest:\n    true\n"),
        ("package.json", r#"{"scripts": {"lint": "true"}}"#),
    ]);
    world.put("justfile", "test:\n    true\n");
    world.put("package.json", "{}");
    world.commit();
    let said = world.fails_with(&["--instructions"]);
    for says in ["has the recipe build: name", "has the script lint: name"] {
        assert!(said.contains(says), "{says}: {said}");
    }
    let elsewhere = "Run `just serve` and `npm run serve`.";
    world.put("AGENTS.md", elsewhere);
    let passed = world.passes_with(&["--instructions"]);
    assert_eq!(passed["unsure"].as_array().unwrap().len(), 2, "{passed}");
    world.says(elsewhere);
    let said = world.fails_with(&[]);
    assert_eq!(said.matches("serve: name").count(), 2, "{said}");
}
