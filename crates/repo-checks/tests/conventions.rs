#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

use repo_checks::{Kind, Listing, SaidBy, System, list_as_on};

fn listed_on(files: &[(&str, &str)], here: System) -> Listing {
    let folder = tempfile::tempdir().unwrap();
    let made = Command::new("git")
        .args(["init", "-q"])
        .current_dir(folder.path())
        .status()
        .unwrap();
    assert!(made.success());
    for (name, text) in files {
        let path = folder.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    list_as_on(folder.path(), here).unwrap()
}

fn listed(files: &[(&str, &str)]) -> Listing {
    listed_on(files, System::Linux)
}

fn usual(listing: &Listing) -> Vec<(&str, &str)> {
    listing
        .checks
        .iter()
        .filter(|check| {
            check
                .from
                .as_ref()
                .is_some_and(|from| from.by == SaidBy::Convention)
        })
        .map(|check| {
            (
                check.script.command.as_str(),
                check.script.directory.as_str(),
            )
        })
        .collect()
}

#[test]
fn a_go_module_gives_its_commands_in_its_folder_below_what_a_file_states() {
    let listing = listed(&[
        ("services/api/go.mod", "module example.com/api\n"),
        ("services/api/testdata/x/go.mod", "module x\n"),
        ("Makefile", "docs:\n\t./docs.sh\n"),
        ("web/justfile", "lint:\n    eslint .\n"),
    ]);
    let rows: Vec<_> = listing
        .checks
        .iter()
        .map(|check| {
            let script = &check.script;
            (
                script.command.as_str(),
                script.directory.as_str(),
                script.file.as_str(),
                check.kind,
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("make docs", ".", "Makefile", Kind::CannotTell),
            ("just lint", "web", "web/justfile", Kind::Lint),
            (
                "go vet ./...",
                "services/api",
                "services/api/go.mod",
                Kind::Lint
            ),
            (
                "go test ./...",
                "services/api",
                "services/api/go.mod",
                Kind::Tests
            ),
        ]
    );
    let from = listing.checks[3].from.as_ref().unwrap();
    assert_eq!(
        (from.by, from.words.as_slice()),
        (SaidBy::Convention, &[String::from("go.mod")][..])
    );
}

#[test]
fn a_go_command_that_a_listed_check_runs_on_the_whole_module_is_not_listed_twice() {
    const BOTH: &[&str] = &["go vet ./...", "go test ./..."];
    const VET: &[&str] = &["go vet ./..."];
    let table: [(&str, &str, &[&str]); 31] = [
        ("Makefile", "test:\n\tgo test ./...\n", VET),
        (
            "Makefile",
            "check:\n\tgo vet ./... && go test -race -timeout 30s ./...\n",
            &[],
        ),
        (
            "Makefile",
            "GO ?= go\nPKGS := $(shell go list ./...)\ntest:\n\t$(GO) test $(PKGS)\n",
            VET,
        ),
        (
            "Makefile",
            "test: bin/tested\nbin/tested:\n\tgo test ./...\n",
            VET,
        ),
        ("Makefile", "test:\n\tgotestsum -- -race ./...\n", VET),
        ("Makefile", "test:\n\tgotestsum\n", VET),
        ("Makefile", "test:\n\tgotestsum -f testname\n", VET),
        (
            "Makefile",
            "test:\n\tgotestsum --packages=./... -- -race\n",
            VET,
        ),
        ("Makefile", "test:\n\tgotestsum --packages=\"./...\"\n", VET),
        (
            "Makefile",
            "test:\n\tgotestsum --packages './cmd ./...' -- -race\n",
            VET,
        ),
        (
            "Makefile",
            "PKGS := $(shell go list ./...)\ntest:\n\tgotestsum -- $(PKGS)\n",
            VET,
        ),
        ("Makefile", "test:\n\tgotestsum -- ./internal/foo\n", BOTH),
        ("Makefile", "test:\n\tgotestsum ./internal/foo\n", BOTH),
        (
            "Makefile",
            "test:\n\tgotestsum --packages=./internal/... -- -race\n",
            BOTH,
        ),
        (
            "Makefile",
            "test:\n\tgotestsum --packages ./internal/foo\n",
            BOTH,
        ),
        ("Makefile", "test:\n\tgotestsum -- -race\n", BOTH),
        ("Makefile", "test:\n\tgotestsum 2>&1 | tee test.log\n", VET),
        ("Makefile", "test:\n\tgotestsum > test.log\n", VET),
        (
            "Makefile",
            "test:\n\tgotestsum --format testname > test.log\n",
            VET,
        ),
        (
            "Makefile",
            "test:\n\tgotestsum 2> err.log -- -race ./...\n",
            VET,
        ),
        ("Makefile", "test:\n\tgotestsum -- -race > test.log\n", BOTH),
        (
            "Makefile",
            "test:\n\tgotestsum -- ./internal/foo 2>&1 | tee test.log\n",
            BOTH,
        ),
        ("Makefile", "test:\n\t./run.sh all\n", VET),
        (
            "package.json",
            "{\"scripts\": {\"test\": \"go test ./...\"}}",
            VET,
        ),
        ("up/justfile", "test:\n    go -C .. test ./...\n", VET),
        ("up/justfile", "test:\n    go test ./...\n", BOTH),
        ("Makefile", "test:\n\tgo test ./internal/...\n", BOTH),
        ("Makefile", "test:\n\tgo test -run Slow ./...\n", BOTH),
        (
            "Makefile",
            "bench:\n\tgo test -run=^$$ -bench . ./...\n",
            BOTH,
        ),
        ("Makefile", "release:\n\tgo test ./... && git push\n", BOTH),
        ("Makefile", "test:\n\techo go test ./...\n", BOTH),
    ];
    for (file, text, expected) in table {
        let listing = listed(&[
            ("go.mod", "module x\n"),
            ("run.sh", "#!/bin/sh\ngo test ./...\n"),
            (file, text),
        ]);
        let commands: Vec<&str> = usual(&listing).iter().map(|usual| usual.0).collect();
        assert_eq!(commands, expected, "{text}");
    }
    let of_a_workspace = listed(&[
        ("a/go.mod", "module a\n"),
        ("b/go.mod", "module b\n"),
        (
            "Makefile",
            "test:\n\tgo vet ./a/... ./b/...\n\tgo test ./a/...\n",
        ),
    ]);
    assert_eq!(usual(&of_a_workspace), [("go test ./...", "b")]);
}

#[test]
fn each_test_preset_that_cmake_would_offer_here_is_listed() {
    let presets = r#"{
  "version": 6,
  "include": ["cmake/more.json"],
  "configurePresets": [{"name": "configures"}],
  "testPresets": [
    {"name": "base", "hidden": true, "configurePreset": "configures"},
    {"name": "on-windows", "hidden": true, "condition": {"type": "equals", "lhs": "${hostSystemName}", "rhs": "Windows"}},
    {"name": "debug", "inherits": "base"},
    {"name": "with space", "inherits": ["base"]},
    {"name": "win", "inherits": ["base", "on-windows"]},
    {"name": "win-child", "inherits": "win"},
    {"name": "freed", "inherits": "win", "condition": null},
    {"name": "own-first", "inherits": "win", "condition": {"type": "inList", "string": "${hostSystemName}", "list": ["Linux", "Darwin"]}},
    {"name": "not-win", "condition": {"type": "not", "condition": {"type": "anyOf", "conditions": [false, {"type": "equals", "lhs": "${hostSystemName}", "rhs": "Windows"}]}}},
    {"name": "by-variable", "condition": {"type": "equals", "lhs": "$env{CI}", "rhs": "1"}},
    {"name": "orphan", "inherits": "nobody"},
    {"name": "ring", "inherits": "round"},
    {"name": "round", "inherits": "ring"}
  ]
}"#;
    let files = [
        ("cpp/CMakeLists.txt", ""),
        ("cpp/CMakePresets.json", presets),
        (
            "cpp/cmake/more.json",
            r#"{"include": ["../CMakePresets.json", "gone.json"], "testPresets": [{"name": "included", "inherits": "base"}, {"name": "unseen", "hidden": true}]}"#,
        ),
    ];
    let names = |listing: &Listing| -> Vec<String> {
        usual(listing)
            .into_iter()
            .map(|(command, directory)| {
                assert_eq!(directory, "cpp");
                command.strip_prefix("ctest --preset ").unwrap().to_owned()
            })
            .collect()
    };
    let on_linux = listed_on(&files, System::Linux);
    assert_eq!(
        names(&on_linux),
        [
            "debug",
            "'with space'",
            "freed",
            "own-first",
            "not-win",
            "by-variable",
            "included"
        ]
    );
    assert!(
        on_linux
            .checks
            .iter()
            .all(|check| check.kind == Kind::Tests)
    );
    assert_eq!(on_linux.no_command, []);
    let errors: Vec<&str> = on_linux
        .not_read
        .iter()
        .map(|not| not.error.as_str())
        .collect();
    for said in [
        "orphan is not listed: it inherits nobody",
        "ring is not listed",
        "round is not listed",
        "it includes gone.json",
    ] {
        assert!(
            errors.iter().any(|error| error.contains(said)),
            "{said}: {errors:?}"
        );
    }
    assert_eq!(errors.len(), 4, "{errors:?}");
    assert_eq!(
        names(&listed_on(&files, System::Windows)),
        [
            "debug",
            "'with space'",
            "win",
            "win-child",
            "freed",
            "by-variable",
            "included"
        ]
    );
}

#[test]
fn a_test_preset_that_a_recipe_runs_is_not_listed_twice() {
    let listing = listed(&[
        (
            "CMakePresets.json",
            r#"{"testPresets": [{"name": "a"}, {"name": "b"}, {"name": "c"}, {"name": "d"}, {"name": "e"}]}"#,
        ),
        (
            "Makefile",
            "test:\n\tctest --preset a\n\tctest --preset=b -j4\nsome:\n\tctest --preset c -R slow\n\tctest --preset d -LE slow\n\tctest --preset e --exclude-regex=slow\n",
        ),
    ]);
    assert_eq!(
        usual(&listing),
        [
            ("ctest --preset c", "."),
            ("ctest --preset d", "."),
            ("ctest --preset e", ".")
        ]
    );
}

#[test]
fn a_cmake_project_without_a_usable_test_preset_gives_no_command_and_one_sentence() {
    let hidden = r#"{"testPresets": [{"name": "a", "hidden": true}]}"#;
    let project = ("cpp/CMakeLists.txt", "enable_testing()\n");
    let inner = ("cpp/src/lib/CMakeLists.txt", "");
    for files in [
        &[project, inner][..],
        &[project, inner, ("cpp/CMakePresets.json", hidden)],
    ] {
        let listing = listed(files);
        assert_eq!(listing.checks, []);
        assert_eq!(listing.not_read, []);
        let [no] = listing.no_command.as_slice() else {
            panic!("{listing:#?}");
        };
        assert_eq!(no.file, "cpp/CMakeLists.txt");
        assert!(no.missing.contains("CMakePresets.json"), "{no:?}");
    }
    for (file, text) in [
        ("Makefile", "test:\n\tcmake -B out && cd out && ctest\n"),
        ("Makefile", "test:\n\tcmake --build cpp/out --target test\n"),
        (
            "cpp/justfile",
            "test:\n    cmake -B build && cmake --build build && make -C build test\n",
        ),
        (
            "cpp/justfile",
            "test:\n    cmake -B build && cd build && make && make test\n",
        ),
        ("cpp/justfile", "test:\n    ninja -C build test\n"),
        ("cpp/Makefile", "test:\n\t$(MAKE) -C build test\n"),
        ("cpp/CMakePresets.json", "{"),
    ] {
        let listing = listed(&[project, (file, text)]);
        assert_eq!(listing.no_command, [], "{text}");
        assert_eq!(usual(&listing), [], "{text}");
    }
    let elsewhere = listed(&[
        project,
        ("other/CMakeLists.txt", ""),
        ("other/Makefile", "test:\n\tctest\n"),
    ]);
    let of_the_repositorys_own_makefile = listed(&[
        project,
        ("cpp/Makefile", "test:\n\t./run.sh\n"),
        ("cpp/justfile", "test:\n    make test\n"),
    ]);
    let by_a_target_no_makefile_read_here_has = listed(&[
        project,
        ("cpp/Makefile", "include more.mk\n"),
        ("cpp/justfile", "test:\n    make test\n"),
    ]);
    let in_the_build_folder_of_another = listed(&[
        project,
        ("other/CMakeLists.txt", ""),
        ("justfile", "test:\n    make -C other/build test\n"),
    ]);
    for listing in [
        elsewhere,
        of_the_repositorys_own_makefile,
        by_a_target_no_makefile_read_here_has,
        in_the_build_folder_of_another,
    ] {
        let files: Vec<&str> = listing
            .no_command
            .iter()
            .map(|no| no.file.as_str())
            .collect();
        assert_eq!(files, ["cpp/CMakeLists.txt"], "{:#?}", listing.checks);
    }
}

#[test]
fn pytest_is_started_as_the_lock_file_says() {
    for (lock, command) in [
        (Some("uv.lock"), "uv run pytest"),
        (Some("poetry.lock"), "poetry run pytest"),
        (None, "pytest"),
    ] {
        let mut files = vec![
            ("py/pyproject.toml", "[project]\n"),
            ("py/tests/unit/test_a.py", ""),
        ];
        files.extend(lock.map(|lock| (lock, "")));
        let listing = listed(&files);
        assert_eq!(usual(&listing), [(command, "py")]);
        assert_eq!(listing.checks[0].kind, Kind::Tests);
    }
}

#[test]
fn pytest_is_not_added_where_a_check_runs_the_tests_or_there_are_none() {
    let project = "[project]\n";
    let tests = ("py/tests/test_a.py", "");
    let table: [(&str, &str, bool); 42] = [
        ("Makefile", "test:\n\tcd py && uv run pytest -q\n", false),
        ("Makefile", "test:\n\tpytest\n", false),
        (
            "py/Makefile",
            "test:\n\tpython -m pytest --cov src tests\n",
            false,
        ),
        ("py/Makefile", "test:\n\tpytest --cov src\n", false),
        ("py/Makefile", "test:\n\tcoverage run -m pytest\n", false),
        (
            "py/Makefile",
            "test:\n\tpython -m unittest discover -s tests\n",
            false,
        ),
        ("Makefile", "test:\n\tpytest py/tests\n", false),
        ("py/Makefile", "test:\n\tpytest tests/test_a.py\n", true),
        ("py/Makefile", "test:\n\tpytest -k fast\n", true),
        ("py/Makefile", "test:\n\tpytest src\n", true),
        ("py/Makefile", "test:\n\tpytest -q src\n", true),
        ("py/Makefile", "test:\n\tpytest -vx src\n", true),
        ("py/Makefile", "test:\n\tpytest -s src\n", true),
        ("py/Makefile", "test:\n\tpytest --verbose src\n", true),
        ("py/Makefile", "test:\n\tpytest -n 4 src\n", true),
        ("py/Makefile", "test:\n\tpytest -v src tests\n", false),
        ("py/Makefile", "test:\n\tpytest -m unit\n", true),
        ("py/Makefile", "test:\n\tpython -m pytest -m unit\n", true),
        ("py/Makefile", "test:\n\tpytest -qm unit\n", true),
        ("py/Makefile", "test:\n\tpython -m unittest\n", false),
        (
            "py/Makefile",
            "test:\n\tpython -m unittest -v discover_me\n",
            true,
        ),
        (
            "py/Makefile",
            "test:\n\tpython -m unittest discover\n",
            false,
        ),
        (
            "py/Makefile",
            "test:\n\tpython -m unittest discover tests\n",
            false,
        ),
        (
            "py/Makefile",
            "test:\n\tpython -m unittest discover -s src\n",
            true,
        ),
        (
            "py/Makefile",
            "test:\n\tpython -m unittest discover -p test_a.py\n",
            true,
        ),
        (
            "py/Makefile",
            "test:\n\tpython -m unittest tests.test_a\n",
            true,
        ),
        (
            "py/Makefile",
            "test:\n\tpython -m unittest -v tests.test_a.Case\n",
            true,
        ),
        (
            "py/Makefile",
            "test:\n\tpytest --ignore tests/integration\n",
            true,
        ),
        (
            "py/Makefile",
            "test:\n\tpytest --ignore=tests/integration\n",
            true,
        ),
        (
            "py/Makefile",
            "test:\n\tpytest --ignore-glob 'tests/slow*'\n",
            true,
        ),
        (
            "py/Makefile",
            "test:\n\tpytest --ignore-glob='tests/slow*'\n",
            true,
        ),
        (
            "py/Makefile",
            "test:\n\tpytest --ignore-glob '*/test_a*'\n",
            true,
        ),
        (
            "py/Makefile",
            "test:\n\tpytest --ignore build --ignore tests/integration\n",
            true,
        ),
        (
            "py/Makefile",
            "test:\n\tpytest --ignore=build --ignore=tests/test_a.py tests\n",
            true,
        ),
        ("py/Makefile", "test:\n\tpytest --ignore tests\n", true),
        ("py/Makefile", "test:\n\tpytest --ignore build\n", false),
        (
            "py/Makefile",
            "test:\n\tpytest --ignore=build tests\n",
            false,
        ),
        (
            "py/Makefile",
            "test:\n\tpytest --ignore-glob 'build/*'\n",
            false,
        ),
        (
            "py/Makefile",
            "test:\n\tpytest --ignore-glob '*/build/*'\n",
            false,
        ),
        ("web/Makefile", "test:\n\tpytest\n", true),
        ("py/Makefile", "test:\n\tpip install . && pytest\n", true),
        ("py/Makefile", "docs:\n\tsphinx-build docs out\n", true),
    ];
    for (file, text, is_added) in table {
        let listing = listed(&[
            ("py/pyproject.toml", project),
            ("py/src/a.py", ""),
            tests,
            (file, text),
        ]);
        assert_eq!(!usual(&listing).is_empty(), is_added, "{text}");
    }
    let stated = listed(&[("py/pyproject.toml", "[tool.pytest.ini_options]\n"), tests]);
    assert_eq!((stated.checks.len(), usual(&stated).len()), (1, 0));
    for files in [
        &[("py/pyproject.toml", project), ("py/tests/a.rs", "")][..],
        &[("py/pyproject.toml", project), ("tests/test_a.py", "")],
    ] {
        assert_eq!(listed(files).checks, [], "{files:?}");
    }
    let broken = listed(&[("py/pyproject.toml", "[project\n"), tests]);
    assert_eq!((broken.checks.len(), broken.not_read.len()), (0, 1));
}
