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
