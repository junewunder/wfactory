#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

use repo_checks::survey;

const PROGRAM: &str = "#!/bin/sh\necho ran > marker\n";
const PYTHON: &str = "def main(): pass\n\nif __name__ == '__main__':\n    main()\n";

fn git(folder: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "protocol.file.allow=always"])
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}

struct Repo(tempfile::TempDir);

impl Repo {
    fn of(files: &[(&str, &str)]) -> Repo {
        let repo = Repo(tempfile::tempdir().unwrap());
        git(repo.0.path(), &["init", "-q"]);
        for (name, text) in files {
            let path = repo.0.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            if *text == PROGRAM {
                os::write_program(&path, text).unwrap();
            } else {
                std::fs::write(&path, text).unwrap();
            }
        }
        repo
    }

    fn standalone(&self) -> Vec<String> {
        let found = survey(self.0.path()).unwrap().standalone_scripts(&[]);
        assert!(!self.0.path().join("marker").exists());
        assert_eq!(found.not_read, []);
        found.scripts.into_iter().map(|it| it.file).collect()
    }
}

#[test]
fn a_script_is_known_by_its_first_line_or_its_entry_point_and_not_by_its_name() {
    let repo = Repo::of(&[
        ("bin/tool", PROGRAM),
        ("scripts/check.sh", "echo a library or not\n"),
        ("scripts/test.py", "import unittest\n"),
        ("scripts/plain.sh", "#!/bin/bash\n"),
        ("scripts/no-ending", "#!/usr/bin/env python3\n"),
        ("scripts/compare.py", PYTHON),
        ("scripts/make.mjs", "if (import.meta.main) {\n  run();\n}\n"),
        ("notes.md", "#!/bin/sh\n"),
    ]);
    assert_eq!(
        repo.standalone(),
        [
            "bin/tool",
            "scripts/compare.py",
            "scripts/make.mjs",
            "scripts/no-ending",
            "scripts/plain.sh",
        ]
    );
}

#[test]
fn files_that_only_run_their_own_tests_come_after_every_other_script() {
    let runs_its_tests = "import unittest\nif __name__ == '__main__':\n    unittest.main()\n";
    let repo = Repo::of(&[
        ("a_test.py", runs_its_tests),
        ("deep/down/in/render.py", PYTHON),
    ]);
    assert_eq!(repo.standalone(), ["deep/down/in/render.py", "a_test.py"]);
}

#[test]
fn ignored_vendored_generated_installed_and_submodule_scripts_are_left_out() {
    let other = Repo::of(&[("run", PROGRAM)]);
    git(other.0.path(), &["add", "."]);
    git(other.0.path(), &["commit", "-qm", "a"]);
    let repo = Repo::of(&[
        (".gitignore", "/ignored\n"),
        (
            ".gitattributes",
            "vendored/** linguist-vendored\nmade/** linguist-generated\n",
        ),
        ("ignored/run", PROGRAM),
        ("vendored/run", PROGRAM),
        ("made/run", PROGRAM),
        ("node_modules/a/run", PROGRAM),
        ("own/run", PROGRAM),
    ]);
    let from = other.0.path().to_str().unwrap();
    git(repo.0.path(), &["submodule", "add", "-q", from, "sub"]);
    assert!(repo.0.path().join("sub/run").exists());
    assert_eq!(repo.standalone(), ["own/run"]);
}

#[test]
fn a_script_is_counted_once_when_a_recipe_runs_it_or_a_link_names_it() {
    let repo = Repo::of(&[
        (
            "package.json",
            r#"{"scripts": {"a": "./tools/by-npm --fast", "b": "cd tools && FAST=1 bash -e ./after-cd", "c": "eslint scripts/linted.py"}}"#,
        ),
        (
            "Makefile",
            "py:\n\tpython3 -u scripts/by_make.py --all\nroot:\n\t$(CURDIR)/tools/below-a-variable\nin:\n\techo \"$$(./tools/substituted)\"\nparsed:\n\tbash -n tools/only-parsed\n",
        ),
        ("justfile", "linked:\n    ./tools/link\n"),
        ("web/Makefile", "serve:\n\t\"$${HERE}/bin/below-its-own\"\n"),
        ("web/bin/below-its-own", PROGRAM),
        ("README.md", "Run it:\n\n```sh\n./tools/by-readme\n```\n"),
        ("tools/by-npm", PROGRAM),
        ("tools/after-cd", PROGRAM),
        ("tools/below-a-variable", PROGRAM),
        ("tools/substituted", PROGRAM),
        ("tools/only-parsed", PROGRAM),
        ("tools/by-readme", PROGRAM),
        ("tools/linked-to", PROGRAM),
        ("scripts/by_make.py", PYTHON),
        ("scripts/linted.py", PYTHON),
    ]);
    symlink("linked-to", repo.0.path().join("tools/link")).unwrap();
    assert_eq!(
        repo.standalone(),
        ["tools/only-parsed", "scripts/linted.py"]
    );
}

#[test]
fn the_folder_make_runs_in_stays_the_same_after_a_change_of_folder() {
    for recipe in [
        "cd web && $(CURDIR)/tools/a",
        "cd web && bash \"$(CURDIR)/tools/a\" --fast",
        "cd web && bash -c 'cd app && $(CURDIR)/tools/a'",
        "cd web && echo \"$$(cd app && $(CURDIR)/tools/a)\"",
        "cd /tmp && $(CURDIR)/tools/a",
        "env -C web $(CURDIR)/tools/a",
        "cd web && cd $(CURDIR)/tools && ./a",
    ] {
        for folder in ["", "sub/"] {
            let makefile = format!("{folder}Makefile");
            let script = format!("{folder}tools/a");
            let below_web = format!("{folder}web/tools/a");
            let below_app = format!("{folder}web/app/tools/a");
            let repo = Repo::of(&[
                (&makefile, &format!("a:\n\t{recipe}\n")),
                (&script, PROGRAM),
                (&below_web, PROGRAM),
                (&below_app, PROGRAM),
                ("other/tools/a", PROGRAM),
            ]);
            let mut left = vec![String::from("other/tools/a"), below_web, below_app];
            left.sort_by_key(|file| (file.matches('/').count(), file.clone()));
            assert_eq!(repo.standalone(), left, "{makefile}: {recipe}");
        }
    }
    let repo = Repo::of(&[
        ("Makefile", "a:\n\tcd web && ./tools/a\n"),
        ("tools/a", PROGRAM),
        ("web/tools/a", PROGRAM),
    ]);
    assert_eq!(repo.standalone(), ["tools/a"]);
}

#[test]
fn a_command_below_the_folder_make_runs_in_is_listed_as_it_can_be_typed() {
    let repo = Repo::of(&[(
        "Makefile",
        "test:\n\tcd web && $(CURDIR)/tools/test.sh\n\t$(CURDIR)/tools/other.sh\n\tcd web && lint --in=$(CURDIR)/a\n\tgit diff :/\n",
    )]);
    let listing = survey(repo.0.path()).unwrap().listing;
    let commands = &listing.checks[0].script.commands;
    let words: Vec<&[String]> = commands.iter().map(|it| it.words.as_slice()).collect();
    let expected: [&[&str]; 4] = [
        &["../tools/test.sh"],
        &["./tools/other.sh"],
        &["lint", "--in=../a"],
        &["git", "diff", ":/"],
    ];
    assert_eq!(words, expected);
}

#[test]
fn a_script_named_run_is_what_an_interpreter_runs_and_what_follows_is_its_argument() {
    for (recipe, left) in [
        ("cd tools && bash run preview", "tools/preview"),
        ("cd tools && python3 run preview", "tools/preview"),
        ("cd tools && node run preview", "tools/preview"),
        ("cd tools && deno run -A preview", "tools/run"),
        ("cd tools && deno run run preview", "tools/preview"),
        ("cd tools && bun run ./preview", "tools/run"),
    ] {
        let package = format!(r#"{{"scripts": {{"a": "{recipe}"}}}}"#);
        let repo = Repo::of(&[
            ("package.json", &package),
            ("tools/run", PROGRAM),
            ("tools/preview", PROGRAM),
        ]);
        assert_eq!(repo.standalone(), [left], "{recipe}");
    }
}

#[test]
fn a_path_outside_the_checkout_does_not_stand_for_a_script_of_the_same_name() {
    let runs_another = [
        "/bin/echo hello",
        "bash /bin/echo",
        "(cd web; ls) && /bin/echo hello",
        "echo `/bin/echo hello`",
        "/opt/$$VERSION/bin/echo",
        "/opt/$$(cat version)/bin/echo",
        "\"/opt/$$(cat version)/bin/echo\"",
        "~/bin/echo",
    ];
    let runs_it = [
        "$$(git rev-parse --show-toplevel)/bin/echo hello",
        "`git rev-parse --show-toplevel`/bin/echo hello",
        "bash $$(git rev-parse --show-toplevel)/bin/echo hello",
        "\"$$(git rev-parse --show-toplevel)/bin/echo\" hello",
        "$${TOP}/bin/echo hello",
    ];
    let left_by = |recipe: &str| {
        let makefile = format!("a:\n\t{recipe}\n");
        Repo::of(&[("Makefile", &makefile), ("bin/echo", PROGRAM)]).standalone()
    };
    for recipe in runs_another {
        assert_eq!(left_by(recipe), ["bin/echo"], "{recipe}");
    }
    for recipe in runs_it {
        assert!(left_by(recipe).is_empty(), "{recipe}");
    }
}
