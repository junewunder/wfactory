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

fn beside(files: &[(&str, &str)], step: &str, check: &str) -> Vec<Unrun> {
    let workflow = steps(&format!("      - run: {step}\n"));
    let mut all = vec![PACKAGE, (".github/workflows/ci.yml", workflow.as_str())];
    all.extend(files);
    not_run(&all, &[("it", check)], &["web/a.js"]).steps
}

fn doubts_of(steps: &[Unrun]) -> &[Doubt] {
    match steps {
        [
            Unrun {
                verdict: Verdict::CannotTell { doubts },
                ..
            },
        ] => doubts,
        other => panic!("{other:#?}"),
    }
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
        ("justfile", "shard n='1':\n    vitest run --shard {{n}}\n"),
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
        "make lint -j 2",
        "npm run lint --silent",
        "npm run lint || exit 1; echo done",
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
    let doubts = |step: &str, check: &str| {
        let named = of_steps(&format!("      - run: {step}\n"), &[("it", check)]);
        doubts_of(&named).to_vec()
    };
    for check in [
        "npm run lint || true",
        "npm run loose",
        "npm run lint; echo done",
        "npm run lint | tee out",
        "make may",
        "sh ci/loses.sh",
        "if [ -n \"$X\" ]; then npm run lint; fi",
        "[ -n \"$CI\" ] || exit 0\nnpm run lint",
        "if [ -z \"$CI\" ]; then exit 0; fi\nnpm run lint",
        "set -e\n[ -n \"$CI\" ] && npm run lint\necho done",
        "lint() { npm run lint || exit 1; }\n[ -z \"$CI\" ] || lint",
        "npm run lint || { [ -z \"$CI\" ] && exit 0; exit 1; }",
        "if ! npm run lint; then [ -z \"$CI\" ] && exit 0; exit 1; fi",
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
        ("npm run lint", "NODE_ENV=test sh -c 'npm run lint'"),
        ("npm run lint", "export NODE_ENV=test; npm run lint"),
        ("npm run lint", "! npm run lint"),
        ("npm test -- --dir e2e", "npm test"),
        ("npm test -- --file e2e.ts", "npm test"),
        ("npm test -- -w x", "npm test"),
        ("npm test -- 2", "npm test"),
        ("npm test", "npm test -- --dir unit"),
        ("yarn test --dir e2e", "yarn test"),
        ("just shard 2", "just shard 1"),
        ("just shard 2", "just shard"),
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
fn a_subshell_can_be_skipped_even_when_its_last_command_starts_a_new_line() {
    for check in [
        r#"[ -n "$SKIP_LINT" ] || (echo linting; npm run lint)"#,
        "set -e\n[ -n \"$CI\" ] && (echo linting\nnpm run lint)\necho done",
        "skip || (echo linting; (echo again; npm run lint))",
        "skip || ready && (echo linting; npm run lint)",
        "set -e\nready && (npm run lint; echo done) && echo passed",
        "ready && (echo linting; npm run lint) && (echo done; true) || true",
    ] {
        let found = beside(&[], "npm run lint", check);
        assert!(
            matches!(doubts_of(&found), [Doubt::MayLoseItsFailure { .. }]),
            "keep lint open when the check can skip the subshell in {check}"
        );
    }
    for check in [
        "ready && (echo linting; npm run lint)",
        "ready && (echo linting; npm run lint) && echo done",
        "ready && (echo linting; npm run lint) && (echo done; true)",
        "set -e\nready && (npm run lint; echo done)",
        "ready && (set -e; npm run lint; echo done)",
        "skip || (echo skipped; true)\nnpm run lint",
        "ready || (exit 1)\nnpm run lint",
    ] {
        assert_eq!(beside(&[], "npm run lint", check), [], "{check}");
    }
}

#[test]
fn a_subshell_leaves_the_outer_shells_exit_on_error_setting_alone() {
    let check = "(set -e; cd web; npm run build)\nnpm run lint\necho done";
    let found = beside(&[], "npm run lint", check);
    assert!(
        matches!(doubts_of(&found), [Doubt::MayLoseItsFailure { .. }]),
        "restore the outer shell's default after set -e in parentheses"
    );
    for check in [
        "set -e\n(set +e; true)\nnpm run lint\necho done",
        "set -e\n(set +e; (set -e; true))\nnpm run lint\necho done",
    ] {
        assert_eq!(beside(&[], "npm run lint", check), [], "{check}");
    }
}

#[test]
fn a_quote_in_a_comment_or_here_document_leaves_the_next_command_outside_the_substitution() {
    for check in [
        "out=\"$(\n  # don't cache\n  npm run gen\n)\"\nnpm run lint",
        "body=\"$(cat <<EOF\nDon't edit\nEOF\n)\"\nnpm run lint",
        "body=\"$(cat <<EOF\nhello\nEOF)\"\nnpm run lint",
    ] {
        assert_eq!(
            beside(&[], "npm run lint", check),
            [],
            "read the final lint command in {check}"
        );
    }
}

#[test]
fn a_quoted_substitution_runs_even_in_an_assignment_or_an_echo() {
    for line in [
        r#"out="$(npm run gen:check)""#,
        r#"echo "generated $(npm run gen:check)""#,
        r#"out="`npm run gen:check`""#,
        r#"echo "`npm run gen:check`""#,
        r#"out="$(echo ")"; npm run gen:check)""#,
        r#"echo "$(echo "$(npm run gen:check)")""#,
        r#"printf "%s" "$(echo first)$(npm run gen:check)""#,
    ] {
        let found = beside(&[], line, "npm run lint");
        assert_eq!(found.len(), 1, "report the generator in {line}");
        let step = format!("|\n          {line}\n          npm run lint");
        let found = beside(&[], &step, "npm run lint");
        assert!(
            matches!(found.as_slice(), [Unrun { verdict: Verdict::RunByNone { only }, .. }]
                if only == &["node gen.js", "git diff --exit-code"]),
            "list the generator commands left by lint in {line}, got {found:?}"
        );
        assert_eq!(beside(&[], line, "npm run gen:check"), [], "{line}");
    }
    for line in [
        r#"echo '$(npm run gen:check)'"#,
        r#"echo "\$(npm run gen:check)""#,
        r#"echo "\`npm run gen:check\`""#,
    ] {
        assert_eq!(beside(&[], line, "npm run lint"), [], "{line}");
    }
    let found = beside(&[], "npm run lint", r#"echo "$(npm run lint)""#);
    assert!(
        matches!(doubts_of(&found), [Doubt::MayLoseItsFailure { .. }]),
        "echo can succeed when the substituted command fails"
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
    assert_eq!(
        doubts_of(std::slice::from_ref(suite)),
        [Doubt::ActionNotRead]
    );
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

#[test]
fn a_step_that_only_asserts_something_is_run_by_a_check_that_asserts_the_same() {
    let clean = "test -z \"$(git status --porcelain)\"";
    let stale = "if [ -n \"$(git status --porcelain)\" ]; then echo stale; exit 1; fi";
    let or_fails = "[ -z \"$(git status --porcelain)\" ] || { echo stale; exit 1; }";
    for assertion in [clean, stale, or_fails] {
        let step = format!("|\n          {assertion}");
        let lone = beside(&[], &step, "npm run lint");
        assert_eq!(lone.len(), 1, "{assertion}");
        assert_eq!(lone[0].verdict, Verdict::RunByNone { only: Vec::new() });
        assert_eq!(beside(&[], &step, assertion), [], "{assertion}");

        let after = |first: &str| format!("|\n          {first}\n          {assertion}");
        let found = beside(&[], &after("npm run lint"), "npm run lint");
        assert!(
            matches!(&found[0].verdict, Verdict::RunByNone { only }
                if matches!(only.as_slice(), [one] if one.contains("git status --porcelain"))),
            "{assertion}: {found:#?}"
        );
        let found = beside(&[], &after("npm run gen"), "npm run gen");
        assert!(
            matches!(doubts_of(&found), [Doubt::CannotFollow { .. }]),
            "{assertion}: {found:#?}"
        );
        let both = format!("set -e\nnpm run gen\n{assertion}");
        assert_eq!(beside(&[], &after("npm run gen"), &both), [], "{assertion}");
    }
    let the_opposite = "[ -n \"$(git status --porcelain)\" ]";
    let found = beside(&[], &format!("|\n          {stale}"), the_opposite);
    assert!(
        matches!(doubts_of(&found), [Doubt::RunsItOtherwise { .. }]),
        "{found:#?}"
    );
    let only_chooses = "|\n          if [ -n \"$X\" ]; then npm run lint; fi";
    assert_eq!(beside(&[], only_chooses, "npm run lint"), []);
}

#[test]
fn a_step_with_variables_of_its_own_is_run_by_a_check_that_sets_the_same() {
    let step = |env: &str| format!("npm test\n        env: {{{env}}}");
    for check in ["npm test", "BROWSER=chrome npm test"] {
        let found = beside(&[], &step("BROWSER: firefox"), check);
        assert!(
            matches!(doubts_of(&found), [Doubt::RunsItOtherwise { .. }]),
            "{check}: {found:#?}"
        );
        assert_eq!(
            found[0].by_hand.as_deref(),
            Some("BROWSER=firefox npm test")
        );
    }
    for check in [
        "B=1 A='x y' npm test",
        "env A='x y' B=1 npm test",
        "export A='x y' B=1; npm test",
    ] {
        assert_eq!(beside(&[], &step("A: x y, B: 1"), check), [], "{check}");
    }
    let named = beside(
        &[],
        "cargo test\n        env: {RUSTFLAGS: -D warnings}",
        "cargo test",
    );
    assert_eq!(
        named[0].by_hand.as_deref(),
        Some("RUSTFLAGS='-D warnings' cargo test")
    );
    let several = "npm test && echo $A\n        env: {A: 1}\n        working-directory: web";
    assert_eq!(
        beside(&[], several, "true")[0].by_hand.as_deref(),
        Some("cd web && A=1 bash -ec 'npm test && echo $A'")
    );
}

#[test]
fn a_prerequisite_that_is_not_found_leaves_open_what_runs() {
    let imported = [
        (
            "justfile",
            "import 'gen.just'\ncheck: lint gen\nlint:\n    npm run lint\n",
        ),
        ("gen.just", "gen:\n    npm run gen\n"),
    ];
    let by_a_pattern = [(
        "Makefile",
        "check: gen.check\n%.check:\n\tnode $*.js\nown.check: Makefile\nempty:\nlint: Makefile web/a.js\n\tnpm run lint\n",
    )];
    for (files, step, runs) in [
        (&imported[..], "just check", "just gen"),
        (&by_a_pattern[..], "make check", "make gen.check"),
        (&by_a_pattern[..], "make own.check", "make own.check"),
        (&by_a_pattern[..], "make empty", "make empty"),
    ] {
        let runs = runs.to_owned();
        let found = beside(files, step, "npm run lint");
        assert_eq!(
            doubts_of(&found),
            [Doubt::PartNotFollowed { runs: runs.clone() }]
        );
        let check = String::from("it");
        let found = beside(files, "npm test", step);
        assert_eq!(doubts_of(&found), [Doubt::CannotFollow { check, runs }]);
        assert_eq!(beside(files, step, step), [], "{step}");
    }
    let there = [by_a_pattern[0], ("web/a.js", "")];
    assert_eq!(beside(&there, "make lint", "npm run lint"), []);
    let twice = beside(&there, "make lint && make lint", "npm run lint");
    assert_eq!(twice, []);
}

#[test]
fn a_line_inside_a_make_condition_may_not_run() {
    for makefile in [
        "lint:\nifdef CI\n\tnpm run lint\nelse\n\techo skipped\nendif\n",
        "ifdef CI\nlint:\n\tnpm run lint\nelse\nlint:\n\techo skipped\nendif\n",
        "ifdef CI\nlint: real\nendif\nlint:\n\techo done\nreal:\n\tnpm run lint\n",
        "LINT = echo skipped\nifdef CI\nLINT = npm run lint\nendif\nlint:\n\t$(LINT)\n",
    ] {
        let found = beside(&[("Makefile", makefile)], "npm run lint", "make lint");
        assert!(
            matches!(doubts_of(&found), [Doubt::MayLoseItsFailure { .. }]),
            "{makefile}: {found:#?}"
        );
    }
    let after = "ifdef CI\nX = 1\nendif\nlint:\n\tnpm run lint\n";
    assert_eq!(
        beside(&[("Makefile", after)], "npm run lint", "make lint"),
        []
    );
}

#[test]
fn an_action_is_left_out_only_if_it_is_known_to_do_nothing_but_set_up() {
    let written = "
      - uses: actions/checkout@v4
      - uses: Swatinem/rust-cache@v2
      - uses: golangci/golangci-lint-action@v6
      - uses: ./.github/actions/lint
      - uses: ./.github/actions/install-and-test
";
    let found = of_steps(written, &[("lint", "golangci-lint run && npm run lint")]);
    let named: Vec<&str> = found.iter().map(command).collect();
    assert_eq!(
        named,
        [
            "golangci/golangci-lint-action@v6",
            "./.github/actions/lint",
            "./.github/actions/install-and-test"
        ]
    );
    for step in &found {
        let step = std::slice::from_ref(step);
        assert_eq!(doubts_of(step), [Doubt::ActionNotRead]);
    }
}
