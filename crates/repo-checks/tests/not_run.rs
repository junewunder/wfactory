#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

use repo_checks::{
    Asked, Doubt, NotRun, Offered, Reason, RunsHere, System, Unrun, Verdict, What, not_run_by_as_on,
};

const PACKAGE: (&str, &str) = (
    "package.json",
    r#"{"scripts": {
        "lint": "eslint .",
        "fix": "eslint . --fix",
        "gen": "node gen.js",
        "gen:check": "npm run gen && git diff --exit-code",
        "check": "npm run lint && npm test",
        "test": "vitest run",
        "loose": "npm run lint || true"
    }}"#,
);

fn steps(steps: &str) -> String {
    format!(
        "on: {{pull_request: {{paths: ['web/**']}}}}\njobs:\n  it:\n    runs-on: ubuntu-latest\n    steps:\n{steps}"
    )
}

fn not_run(files: &[(&str, &str)], offered: &[(&str, &str)], changed: &[&str]) -> NotRun {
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
    let commands: Vec<(&str, Vec<String>)> = offered
        .iter()
        .map(|(check, text)| (*check, ["sh", "-c", text].map(String::from).to_vec()))
        .collect();
    let offered: Vec<Offered<'_>> = commands
        .iter()
        .map(|(check, command)| Offered { check, command })
        .collect();
    let changed: Vec<String> = changed.iter().map(ToString::to_string).collect();
    let asked = Asked {
        offered: &offered,
        changed: &changed,
        base: "main",
    };
    not_run_by_as_on(repo.path(), &asked, System::Linux).unwrap()
}

fn of_steps(written: &str, offered: &[(&str, &str)]) -> Vec<Unrun> {
    let workflow = steps(written);
    let files = [
        PACKAGE,
        (".github/workflows/ci.yml", workflow.as_str()),
        ("ci/all.sh", "#!/bin/sh\nset -e\nnpm run lint\nnpm test\n"),
        ("ci/loses.sh", "npm run lint\nnpm test\n"),
        ("ci/all.py", "print('no shell')\n"),
        ("web/package.json", r#"{"scripts": {"lint": "eslint ."}}"#),
        ("Makefile", "lint:\n\tnpm run lint\nmay:\n\t-npm run lint\n"),
    ];
    let found = not_run(&files, offered, &["web/a.js"]);
    assert_eq!(found.not_read, []);
    found.steps
}

fn command(step: &Unrun) -> &str {
    match &step.what {
        What::Command { command, .. } => command,
        What::Action { action } => action,
    }
}

const LINT_AND_GENERATOR: &str = "
      - uses: actions/checkout@v4
      - uses: pnpm/action-setup@v4
      - run: npm ci
      - run: npm run lint
      - name: Generated files
        run: npm run gen:check
";

#[test]
fn a_change_that_triggers_lint_and_a_generator_check_names_the_one_no_check_runs() {
    let named = of_steps(LINT_AND_GENERATOR, &[("lint", "npm run lint")]);
    let [only] = named.as_slice() else {
        panic!("{named:#?}");
    };
    assert_eq!(only.name.as_deref(), Some("Generated files"));
    assert_eq!(command(only), "npm run gen:check");
    assert_eq!(only.verdict, Verdict::RunByNone { only: Vec::new() });
    assert_eq!(only.by_hand.as_deref(), Some("npm run gen:check"));
    assert_eq!(only.runs_here, RunsHere::Yes);
}

#[test]
fn a_change_outside_the_workflows_paths_and_a_repository_with_no_workflow_name_nothing() {
    let workflow = steps(LINT_AND_GENERATOR);
    let ci = (".github/workflows/ci.yml", workflow.as_str());
    let offered = [("lint", "npm run lint")];
    let outside = not_run(&[PACKAGE, ci], &offered, &["docs/a.md"]);
    assert_eq!(outside, NotRun::default());
    let inside = not_run(&[PACKAGE, ci], &offered, &["docs/a.md", "web/a.js"]);
    assert_eq!(inside.steps.len(), 1);
    let with_none = not_run(&[PACKAGE], &offered, &["web/a.js"]);
    assert_eq!(with_none, NotRun::default());
}

#[test]
fn a_step_and_a_check_that_reach_the_same_command_count_as_one() {
    for check in [
        "npm run lint",
        "yarn lint",
        "npx eslint .",
        "make lint",
        "make -j4 lint",
        "npm run check",
        "sh ci/all.sh",
        "./ci/all.sh",
        "bash -e ci/loses.sh",
        "true && npm run lint",
    ] {
        let named = of_steps("      - run: npm run lint\n", &[("all", check)]);
        assert_eq!(named, [], "{check}");
    }
    for step in ["npm run check", "make lint", "ci/all.sh", "npx eslint ."] {
        let offered = [("lint", "npm run lint"), ("test", "npm test")];
        let named = of_steps(&format!("      - run: {step}\n"), &offered);
        assert_eq!(named, [], "{step}");
    }
}

#[test]
fn a_check_that_may_not_cover_a_step_is_said_to_leave_it_open() {
    let of_all = |named: &[Unrun], of: &str| match named {
        [
            Unrun {
                verdict: Verdict::CannotTell { doubts },
                ..
            },
        ] => doubts.clone(),
        other => panic!("{of}: {other:#?}"),
    };
    let doubts = |step: &str, check: &str| {
        let named = of_steps(&format!("      - run: {step}\n"), &[("it", check)]);
        of_all(&named, &format!("{step} by {check}"))
    };
    for check in [
        "npm run lint || true",
        "npm run loose",
        "npm run lint; echo done",
        "npm run lint | tee out",
        "make may",
        "sh ci/loses.sh",
        "if [ -n \"$X\" ]; then npm run lint; fi",
    ] {
        let found = doubts("npm run lint", check);
        assert!(
            matches!(found.as_slice(), [Doubt::MayLoseItsFailure { .. }]),
            "{check}: {found:?}"
        );
    }
    for (step, check) in [
        ("npm run lint -- --max-warnings 0", "npm run lint"),
        ("npm run lint", "npm run fix"),
        ("npm run lint", "npm run lint -- --quiet"),
        ("npm run lint", "make -n lint"),
        ("npm run lint", "cd web && npm run lint"),
        ("npm run lint", "NODE_ENV=test npm run lint"),
        ("cargo test --workspace", "cargo test -p {package}"),
    ] {
        let found = doubts(step, check);
        assert!(
            matches!(found.as_slice(), [Doubt::RunsItOtherwise { .. }]),
            "{step} by {check}: {found:?}"
        );
    }
    for check in ["python3 ci/all.py", "cargo xtask check", "npm run missing"] {
        let runs = check.to_owned();
        let it = String::from("it");
        assert_eq!(
            doubts("npm run lint", check),
            [Doubt::CannotFollow { check: it, runs }]
        );
    }
    let found = doubts("npm run gen -- $GEN", "npm run gen -- $GEN");
    assert!(
        matches!(found.as_slice(), [Doubt::KnownOnlyWhenItRuns { .. }]),
        "{found:?}"
    );
}

#[test]
fn a_step_run_in_part_names_the_part_that_is_left() {
    let step = "      - run: |\n          npm run lint\n          npm test\n        working-directory: ./\n";
    let named = of_steps(step, &[("lint", "npm run lint")]);
    assert_eq!(
        named[0].verdict,
        Verdict::RunByNone {
            only: vec![String::from("vitest run")]
        }
    );
    assert_eq!(
        named[0].by_hand.as_deref(),
        Some("bash -ec 'npm run lint\nnpm test'")
    );
}

#[test]
fn a_step_that_cannot_run_here_says_why_and_offers_no_command() {
    let workflow = "
on: pull_request
jobs:
  mac:
    runs-on: macos-latest
    steps:
      - run: npm run lint
  both:
    runs-on: ${{ matrix.os }}
    strategy: {matrix: {os: [ubuntu-latest, windows-latest]}}
    steps:
      - run: npm run lint
      - run: npm run lint
        if: runner.os == 'Linux'
  other:
    runs-on: ubuntu-latest
    steps:
      - uses: some/browser-suite@v1
      - run: npm test
        working-directory: web
        env: {TOKEN: '${{ secrets.TOKEN }}'}
  shared:
    uses: example/shared/.github/workflows/x.yml@v1
";
    let files = [PACKAGE, (".github/workflows/ci.yml", workflow)];
    let found = not_run(&files, &[("lint", "npm run lint")], &["a"]);
    let [mac, both, suite, secret, shared] = found.steps.as_slice() else {
        panic!("{:#?}", found.steps);
    };
    assert_eq!(mac.verdict, Verdict::RunByNone { only: Vec::new() });
    let needs_a_mac = Reason::NeedsAnotherSystem {
        systems: vec![System::Mac],
    };
    assert_eq!(mac.because, [needs_a_mac]);
    assert_eq!(
        both.verdict,
        Verdict::RunOnlyOnThisSystem {
            checks: vec![String::from("lint")],
            not_on: vec![System::Windows]
        }
    );
    assert_eq!(command(suite), "some/browser-suite@v1");
    assert!(matches!(
        secret.because.as_slice(),
        [Reason::ReadsASecret { .. }]
    ));
    for step in [mac, suite, secret, shared] {
        assert_eq!(step.by_hand, None, "{step:?}");
    }
    assert!(matches!(
        &shared.verdict,
        Verdict::CannotTell { doubts } if matches!(doubts.as_slice(), [Doubt::StepsNotRead { .. }])
    ));
}

#[test]
fn a_workflow_that_cannot_be_read_is_named() {
    let files = [(".github/workflows/ci.yml", "on: [")];
    let found = not_run(&files, &[], &["a"]);
    assert_eq!(found.steps, []);
    assert_eq!(found.not_read[0].file, ".github/workflows/ci.yml");
}
