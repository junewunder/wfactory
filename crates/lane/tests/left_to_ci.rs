#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{Clock, LeftToCi, NeededChecks, OwnerChecks, OwnerScope, Repo, RunCheck};
use support::{Harness, git, run_check};

const WORKFLOW: &str = "
on:
  pull_request:
    paths: ['web/**']
jobs:
  checks:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: npm ci
      - run: npm run lint
      - name: Generated files
        run: npm run gen:check
";
const PACKAGE: &str = r#"{"scripts": {"lint": "eslint .", "gen:check": "node gen.js --check", "all": "npm run lint"}}"#;

fn on_a_branch(files: &[(&str, &str)]) -> Harness {
    let harness = Harness::new();
    for (name, text) in files {
        writes(&harness, name, text);
    }
    git(&harness.root, &["add", "-A"]);
    git(
        &harness.root,
        &["commit", "-q", "--allow-empty", "-m", "on main"],
    );
    git(&harness.root, &["push", "-q", "origin", "main"]);
    git(&harness.root, &["checkout", "-q", "-b", "work"]);
    harness
}

fn writes(harness: &Harness, name: &str, text: &str) {
    let path = harness.root.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn asked(harness: &Harness, command: &[&str], left: Vec<LeftToCi>) -> NeededChecks {
    let lint = RunCheck {
        command: command.iter().map(ToString::to_string).collect(),
        ..run_check("lint", "lint")
    };
    OwnerScope::new(harness.root.clone(), Vec::new(), None)
        .with_checks(vec![lint])
        .with_steps_left_to_ci(left)
        .needed_checks(
            &mut harness.store(),
            &*harness.os,
            harness.clock.now(),
            &Repo::new(&harness.root),
            &OwnerChecks::new(),
        )
        .unwrap()
}

#[test]
fn a_change_names_the_step_ci_alone_runs_until_the_factory_leaves_it_to_ci() {
    let harness = on_a_branch(&[
        ("package.json", PACKAGE),
        (".github/workflows/ci.yml", WORKFLOW),
    ]);
    let all = ["npm", "run", "all"];
    writes(&harness, "docs/a.md", "new\n");
    let outside = asked(&harness, &all, Vec::new());
    assert!(outside.ci.says_nothing(), "{:?}", outside.ci);
    assert!(!outside.in_words().contains("CI"));

    writes(&harness, "web/a.js", "new\n");
    let needed = asked(&harness, &all, Vec::new());
    let words = needed.in_words();
    assert!(
        words.ends_with(
            "no check here is known to run them:\n- Generated files (job checks, .github/workflows/ci.yml): no check here runs it. By hand: npm run gen:check"
        ),
        "{words}"
    );
    let json = serde_json::to_value(&needed).unwrap();
    assert_eq!(json["ci"]["steps"][0]["verdict"], "run_by_none");
    assert_eq!(json["ci"]["steps"][0]["command"], "npm run gen:check");

    let unclear = asked(&harness, &["python3", "all.py"], Vec::new()).in_words();
    assert!(
        unclear.contains(
            "- npm run lint (job checks, .github/workflows/ci.yml): cannot tell whether a check here runs it, since lint runs python3 all.py, and what that runs cannot be followed."
        ),
        "{unclear}"
    );

    for step in ["Generated files", "npm run  gen:check"] {
        let left = LeftToCi::new(step, "It needs the generator CI installs.").unwrap();
        let known = asked(&harness, &all, vec![left]);
        assert_eq!((known.ci.steps.len(), known.ci.left_to_ci), (0, 1));
        assert!(
            known.in_words().ends_with("leaves to CI: 1."),
            "{}",
            known.in_words()
        );
    }
}

#[test]
fn a_repository_with_no_workflow_adds_no_line() {
    let harness = on_a_branch(&[("package.json", PACKAGE)]);
    writes(&harness, "web/a.js", "new\n");
    let needed = asked(&harness, &["npm", "run", "lint"], Vec::new());
    assert!(!needed.in_words().contains("CI"), "{}", needed.in_words());
    let json = serde_json::to_value(&needed).unwrap();
    assert_eq!(json.get("ci"), None);
}

#[test]
fn a_step_left_to_ci_needs_a_reason() {
    let refused = LeftToCi::new("Browser suite", " ").unwrap_err().to_string();
    assert!(refused.contains("lacks the reason"), "{refused}");
    assert!(LeftToCi::new("", "why").is_err());
}
