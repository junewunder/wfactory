#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

use repo_checks::{AsInCi, InCi, Listing, Script, System, list_as_on};

const MYPY: &str = "[tool.mypy]\nstrict = true\n";

fn listed(files: &[(&str, &str)]) -> Listing {
    let repo = tempfile::tempdir().unwrap();
    let made = Command::new("git")
        .args(["init", "-q"])
        .current_dir(repo.path())
        .status()
        .unwrap();
    assert!(made.success());
    for (name, text) in files {
        let path = repo.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap_or(Path::new("/"))).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let listing = list_as_on(repo.path(), System::Linux).unwrap();
    assert_eq!(listing.not_read, []);
    listing
}

fn with_jobs(files: &[(&str, &str)], jobs: &str) -> Listing {
    let workflow = format!("on: pull_request\njobs:\n{jobs}");
    listed(&[files, &[(".github/workflows/ci.yml", &workflow)]].concat())
}

fn with_steps(files: &[(&str, &str)], steps: &str) -> Listing {
    with_jobs(
        files,
        &format!("  all:\n    runs-on: ubuntu-latest\n    steps:\n{steps}"),
    )
}

fn commands(listing: &Listing) -> Vec<&str> {
    let checks = listing.checks.iter();
    checks.map(|check| check.script.command.as_str()).collect()
}

fn script<'a>(listing: &'a Listing, command: &str) -> &'a Script {
    let mut checks = listing.checks.iter().map(|check| &check.script);
    checks
        .find(|script| script.command == command)
        .unwrap_or_else(|| panic!("no {command}: {:?}", commands(listing)))
}

fn of(found: &[InCi]) -> Vec<&str> {
    found.iter().map(|it| it.command.as_str()).collect()
}

#[test]
fn mypy_is_given_no_path_where_its_settings_name_what_it_checks() {
    for (settings, command) in [
        ("files = [\"src\"]", "mypy"),
        ("files = \"src, tests\"", "mypy"),
        ("packages = [\"app\"]", "mypy"),
        ("modules = [\"app\"]", "mypy"),
        ("files = []", "mypy ."),
        ("strict = true", "mypy ."),
    ] {
        let project = format!("[tool.mypy]\n{settings}\n");
        let listing = listed(&[("pyproject.toml", &project)]);
        assert_eq!(commands(&listing), [command], "{settings}");
    }
}

#[test]
fn a_guessed_command_gives_way_to_the_one_the_workflow_runs() {
    let table = [
        (MYPY, "mypy src tests", "mypy src tests", Some("mypy .")),
        (MYPY, "mypy .", "mypy .", None),
        (MYPY, "python -m mypy .", "mypy .", None),
        (
            MYPY,
            "uv run --locked mypy src",
            "uv run --locked mypy src",
            Some("mypy ."),
        ),
        (
            MYPY,
            "MYPYPATH=src mypy .",
            "env MYPYPATH=src mypy .",
            Some("mypy ."),
        ),
        (
            "[tool.pyright]\n",
            "pyright --ignoreexternal --verifytypes app",
            "pyright --ignoreexternal --verifytypes app",
            Some("pyright"),
        ),
        (
            "[tool.pytest.ini_options]\n",
            "pytest -m \"not slow\"",
            "pytest -m 'not slow'",
            Some("pytest"),
        ),
        (
            "[tool.ruff]\n",
            "ruff format --check src",
            "ruff check .",
            None,
        ),
        ("[tool.mypy]\nfiles = [\"src\"]\n", "mypy", "mypy", None),
    ];
    for (project, runs, command, guess) in table {
        let step = format!("      - run: {runs}\n");
        let listing = with_steps(&[("pyproject.toml", project)], &step);
        assert_eq!(commands(&listing), [command], "{runs}");
        let in_ci = &script(&listing, command).in_ci;
        assert_eq!(in_ci.otherwise, [], "{runs}");
        let taken = in_ci.taken.as_ref();
        assert_eq!(taken.map(|taken| taken.guess.as_str()), guess, "{runs}");
    }
}

#[test]
fn a_guess_stays_and_the_workflows_command_is_told_where_it_cannot_be_taken_as_it_is() {
    let table: [(&str, &str, &[&str]); 9] = [
        (
            "      - run: mypy src\n      - run: mypy tests\n",
            "mypy .",
            &["mypy src", "mypy tests"],
        ),
        ("      - run: mypy src/*.py\n", "mypy .", &["mypy src/*.py"]),
        (
            "      - run: mypy ${{ github.workspace }}/src\n",
            "mypy .",
            &["mypy ${{ github.workspace }}/src"],
        ),
        ("      - run: mypy src || true\n", "mypy .", &["mypy src"]),
        (
            "      - run: mypy src\n        env:\n          TOKEN: ${{ secrets.TOKEN }}\n",
            "mypy .",
            &["mypy src"],
        ),
        ("      - run: mypy --version\n", "mypy .", &[]),
        ("      - run: pyright src\n", "mypy .", &[]),
        (
            "      - run: mypy src\n        working-directory: web\n",
            "mypy .",
            &[],
        ),
        (
            "      - run: mypy src\n      - run: mypy .\n",
            "mypy .",
            &[],
        ),
    ];
    for (steps, command, told) in table {
        let listing = with_steps(&[("pyproject.toml", MYPY)], steps);
        let in_ci = &script(&listing, command).in_ci;
        assert_eq!(in_ci.taken, None, "{steps}");
        assert_eq!(of(&in_ci.otherwise), told, "{steps}");
    }
    let rewrites = with_steps(
        &[("pyproject.toml", "[tool.black]\n")],
        "      - run: black src\n",
    );
    let in_ci = &script(&rewrites, "black --check .").in_ci;
    assert_eq!(of(&in_ci.otherwise), ["black src"]);
}

#[test]
fn a_run_that_checks_nothing_is_told_apart_and_never_taken() {
    let pytest = "[tool.pytest.ini_options]\n";
    let table = [
        (pytest, "pytest", "pytest --collect-only"),
        (pytest, "pytest", "pytest --co"),
        (pytest, "pytest", "python -m pytest -q --co tests"),
        (pytest, "pytest", "env PYTEST_ADDOPTS=--collect-only pytest"),
        (MYPY, "mypy .", "mypy -V"),
    ];
    for (project, guess, runs) in table {
        let files = [("pyproject.toml", project)];
        let step = format!("      - run: {runs}\n");
        let listing = with_steps(&files, &step);
        assert_eq!(commands(&listing), [guess], "{runs}");
        let in_ci = &script(&listing, guess).in_ci;
        assert_eq!(in_ci.taken, None, "{runs}");
        assert_eq!(in_ci.otherwise, [], "{runs}");
        assert_eq!(of(&in_ci.without_checking), [runs], "{runs}");
    }

    let both = "      - run: pytest --co\n      - run: docker build .\n      - run: pytest tests\n";
    let listing = with_steps(&[("pyproject.toml", pytest)], both);
    let in_ci = &script(&listing, "pytest tests").in_ci;
    assert_eq!(of(&in_ci.without_checking), ["pytest --co"]);
    assert_eq!(of(&in_ci.builds_first), ["docker build ."]);

    let package = r#"{"scripts": {"test": "pytest"}}"#;
    let listing = with_steps(
        &[("package.json", package)],
        "      - run: npm run test -- --co\n",
    );
    let in_ci = &script(&listing, "npm run test").in_ci;
    assert_eq!(in_ci.otherwise, []);
    assert_eq!(of(&in_ci.without_checking), ["npm run test -- --co"]);
}

#[test]
fn a_command_among_the_lines_of_a_step_keeps_the_expressions_it_is_written_with() {
    let table = [
        (
            "mypy ${{ github.workspace }}/src",
            "mypy ${{ github.workspace }}/src",
        ),
        (
            "mypy ${{ github.workspace }}/src ${{ github.event.number }}",
            "mypy ${{ github.workspace }}/src ${{ github.event.number }}",
        ),
        (
            "mypy --python-version '3.12' \"${{ github.workspace }}/my src\"",
            "mypy --python-version 3.12 \"${{ github.workspace }}/my src\"",
        ),
        (
            "bash -c 'mypy ${{ github.workspace }}/src'",
            "mypy ${{ github.workspace }}/src",
        ),
    ];
    for (runs, told) in table {
        let steps = format!("      - run: |\n          echo checking\n          {runs}\n");
        let listing = with_steps(&[("pyproject.toml", MYPY)], &steps);
        let in_ci = &script(&listing, "mypy .").in_ci;
        assert_eq!(in_ci.taken, None, "{runs}");
        assert_eq!(of(&in_ci.otherwise), [told], "{runs}");
    }
}

#[test]
fn a_declared_script_stays_and_is_told_what_the_workflow_runs_instead() {
    let package = r#"{"scripts": {"lint": "eslint .", "test": "jest unit", "e2e": "jest e2e"}}"#;
    let table: [(&str, &str, &[&str]); 5] = [
        ("npm run lint", "npm run lint", &[]),
        (
            "npm run lint -- --quiet",
            "npm run lint",
            &["npm run lint -- --quiet"],
        ),
        (
            "npx eslint . --quiet",
            "npm run lint",
            &["npx eslint . --quiet"],
        ),
        ("npx eslint .", "npm run lint", &[]),
        ("npm run e2e", "npm run test", &[]),
    ];
    for (runs, command, told) in table {
        let step = format!("      - run: {runs}\n");
        let listing = with_steps(&[("package.json", package)], &step);
        let in_ci = &script(&listing, command).in_ci;
        assert_eq!(in_ci.taken, None, "{runs}");
        assert_eq!(of(&in_ci.otherwise), told, "{runs}");
    }
}

#[test]
fn a_build_that_every_run_of_a_check_comes_after_is_named_with_its_step() {
    let package = r#"{"scripts": {"build": "tsup", "lint": "eslint .", "verify-packed": "node verify.js", "whole": "npm run build && node verify.js"}}"#;
    let files = [("package.json", package)];
    let listing = with_steps(
        &files,
        "      - uses: actions/checkout@v4\n      - run: npm ci\n      - run: npm run lint\n      - name: Build the packages\n        run: npm run build\n      - run: npm run verify-packed\n      - run: npm run whole\n",
    );
    let build = InCi {
        command: String::from("npm run build"),
        step: Some(String::from("Build the packages")),
        job: String::from("all"),
        file: String::from(".github/workflows/ci.yml"),
    };
    let first = |command| &script(&listing, command).in_ci.builds_first;
    assert_eq!(first("npm run verify-packed"), &[build]);
    for command in ["npm run lint", "npm run build", "npm run whole"] {
        assert_eq!(script(&listing, command).in_ci, AsInCi::default());
    }

    let both = "      - run: npm run verify-packed\n      - run: npm run build\n      - run: npm run verify-packed\n";
    let table: [(&str, &[&str]); 4] = [
        (both, &[]),
        (
            "      - run: npm run build && npm run verify-packed\n",
            &["npm run build"],
        ),
        (
            "      - uses: ./.github/actions/build\n      - run: npm run verify-packed\n",
            &["uses ./.github/actions/build"],
        ),
        (
            "      - uses: docker/setup-buildx-action@v3\n      - run: npm run verify-packed\n",
            &[],
        ),
    ];
    for (steps, builds) in table {
        let listing = with_steps(&files, steps);
        let in_ci = &script(&listing, "npm run verify-packed").in_ci;
        assert_eq!(of(&in_ci.builds_first), builds, "{steps}");
    }
}

#[test]
fn a_command_that_says_no_kind_is_a_build_where_its_step_is_named_one() {
    let package = r#"{"scripts": {"lint": "eslint .", "prepack": "node pack.js", "verify-packed": "node verify.js"}}"#;
    let files = [("package.json", package)];
    let table: [(&str, &str, &[&str]); 9] = [
        (
            "Build the packages",
            "node scripts/prepare.js",
            &["node scripts/prepare.js"],
        ),
        (
            "Build the packages",
            "npm ci && mkdir -p dist && node prepare.js --all",
            &["node prepare.js --all"],
        ),
        (
            "Build the packages",
            "npm run prepack",
            &["npm run prepack"],
        ),
        ("Build the packages", "npm run lint", &[]),
        ("Build the packages", "node --version", &[]),
        ("Build the packages", "git push && npm publish", &[]),
        ("Prepare", "node scripts/prepare.js", &[]),
        ("Install build tools", "node scripts/prepare.js", &[]),
        ("Build and test", "node scripts/prepare.js", &[]),
    ];
    for (name, runs, builds) in table {
        let steps = format!(
            "      - name: {name}\n        run: {runs}\n      - run: npm run verify-packed\n"
        );
        let listing = with_steps(&files, &steps);
        let in_ci = &script(&listing, "npm run verify-packed").in_ci;
        assert_eq!(of(&in_ci.builds_first), builds, "{name}: {runs}");
        for build in &in_ci.builds_first {
            assert_eq!(build.step.as_deref(), Some(name), "{runs}");
        }
    }

    let by_python = "      - name: Build the packages\n        shell: python\n        run: |\n          import prepare\n          prepare.all()\n      - run: npm run verify-packed\n";
    let listing = with_steps(&files, by_python);
    let in_ci = &script(&listing, "npm run verify-packed").in_ci;
    assert_eq!(of(&in_ci.builds_first), ["import prepare …"]);
}

#[test]
fn a_build_in_a_job_before_counts_only_where_its_files_are_brought_over() {
    let package = r#"{"scripts": {"build": "tsup", "verify-packed": "node verify.js"}}"#;
    for (brings, builds) in [
        (
            "      - uses: actions/download-artifact@v4\n",
            &["npm run build"][..],
        ),
        ("", &[]),
    ] {
        let jobs = format!(
            "  build:\n    name: Build all\n    runs-on: ubuntu-latest\n    steps:\n      - run: npm run build\n  middle:\n    needs: build\n    runs-on: ubuntu-latest\n    steps:\n      - run: echo\n  verify:\n    needs: [middle]\n    runs-on: ubuntu-latest\n    steps:\n{brings}      - run: npm run verify-packed\n"
        );
        let listing = with_jobs(&[("package.json", package)], &jobs);
        let in_ci = &script(&listing, "npm run verify-packed").in_ci;
        assert_eq!(of(&in_ci.builds_first), builds, "{brings}");
    }
}

#[test]
fn a_step_that_differs_by_its_matrix_is_told_once_as_it_is_written() {
    let package = r#"{"scripts": {"verify-packed": "node verify.js"}}"#;
    let listing = with_jobs(
        &[("package.json", package), ("pyproject.toml", MYPY)],
        "  all:\n    runs-on: ubuntu-latest\n    strategy:\n      matrix:\n        of: [a, b]\n    steps:\n      - run: docker build ${{ matrix.of }}\n      - run: mypy ${{ matrix.of }}\n      - run: npm run verify-packed\n",
    );
    let packed = &script(&listing, "npm run verify-packed").in_ci;
    assert_eq!(of(&packed.builds_first), ["docker build ${{ matrix.of }}"]);
    let types = &script(&listing, "mypy .").in_ci;
    assert_eq!(types.taken, None);
    assert_eq!(of(&types.otherwise), ["mypy ${{ matrix.of }}"]);
}

#[test]
fn a_run_for_the_packages_a_filter_picks_says_nothing_of_the_others() {
    let package = r#"{"scripts": {"test": "jest"}}"#;
    for (runs, builds) in [
        ("npx turbo run test --filter a", &[][..]),
        ("pnpm run --filter=./a/* test", &[]),
        ("npx turbo run test", &["docker build ."]),
    ] {
        let listing = with_steps(
            &[("a/package.json", package), ("b/package.json", package)],
            &format!("      - run: docker build .\n      - run: {runs}\n"),
        );
        let scripts = listing.checks.iter().map(|check| &check.script);
        let told: Vec<_> = scripts.map(|it| of(&it.in_ci.builds_first)).collect();
        assert_eq!(told, [builds, builds], "{runs}");
    }
}
