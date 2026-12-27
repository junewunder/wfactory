#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use lane::{Clock, NeededChecks, OnTheseFiles, OperatorCheck, OwnerChecks, OwnerScope, Repo};
use support::{GREETING, Harness, git, run_check};

const DOCS: &str = "docs";
const SRC: &str = "src";

fn covering(name: &str, pattern: &str) -> OperatorCheck {
    OperatorCheck::from(run_check(name, name))
        .covers([pattern])
        .unwrap()
}

fn docs_and_src() -> Vec<OperatorCheck> {
    vec![covering(DOCS, "docs/**"), covering(SRC, "src/**")]
}

fn writes(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn commits(root: &Path, message: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", message]);
}

fn on_a_branch_after(files: &[&str]) -> Harness {
    let harness = Harness::new();
    for file in files {
        writes(&harness.root, file, &format!("the text of {file}\n"));
    }
    if !files.is_empty() {
        commits(&harness.root, "on the default branch");
        git(&harness.root, &["push", "-q", "origin", "main"]);
    }
    git(&harness.root, &["checkout", "-q", "-b", "work"]);
    harness
}

fn asked(harness: &Harness, checks: Vec<OperatorCheck>) -> NeededChecks {
    OwnerScope::new(harness.root.clone(), Vec::new(), None)
        .with_checks(checks)
        .needed_checks(
            &mut harness.store(),
            &*harness.os,
            harness.clock.now(),
            &Repo::new(&harness.root),
            &OwnerChecks::new(),
        )
        .unwrap()
}

fn called_for(needed: &NeededChecks) -> Vec<(&str, Vec<&str>)> {
    needed
        .checks
        .iter()
        .map(|needed| {
            let by = needed.called_for_by.iter().map(String::as_str).collect();
            (needed.check.as_str(), by)
        })
        .collect()
}

#[test]
fn a_change_calls_for_the_checks_that_cover_its_paths_and_names_what_none_covers() {
    let harness = on_a_branch_after(&[]);
    writes(&harness.root, "docs/a.md", "new\n");
    let needed = asked(&harness, docs_and_src());
    assert_eq!(called_for(&needed), [(DOCS, vec!["docs/a.md"])]);
    assert_eq!(needed.checks[0].on_these_files, OnTheseFiles::NeverRan);
    assert!(needed.covered_by_no_check.is_empty());

    writes(&harness.root, "tools/run.sh", "new\n");
    let needed = asked(&harness, docs_and_src());
    assert_eq!(called_for(&needed), [(DOCS, vec!["docs/a.md"])]);
    assert_eq!(needed.covered_by_no_check, ["tools/run.sh"]);
    let words = needed.in_words();
    assert!(
        words.contains("- docs, called for by docs/a.md: never ran on these files")
            && words.ends_with("No check covers: tools/run.sh."),
        "{words}"
    );
}

#[test]
fn a_change_committed_on_the_branch_calls_for_its_check_when_the_work_tree_is_clean() {
    let harness = on_a_branch_after(&["src/lib.rs"]);
    writes(&harness.root, "docs/a.md", "new\n");
    commits(&harness.root, "the change");
    assert_eq!(git(&harness.root, &["status", "--porcelain"]), "");
    let needed = asked(&harness, docs_and_src());
    assert_eq!(called_for(&needed), [(DOCS, vec!["docs/a.md"])]);

    std::fs::remove_file(harness.root.join("docs/a.md")).unwrap();
    assert_eq!(
        asked(&harness, docs_and_src()).changed,
        0,
        "a file taken back to what the default branch holds is no change"
    );
}

#[test]
fn a_deleted_file_and_both_ends_of_a_rename_count_as_changed() {
    let harness = on_a_branch_after(&["docs/gone.md", "docs/moved.md"]);
    std::fs::remove_file(harness.root.join("docs/gone.md")).unwrap();
    let needed = asked(&harness, docs_and_src());
    assert_eq!(called_for(&needed), [(DOCS, vec!["docs/gone.md"])]);

    git(&harness.root, &["checkout", "-q", "--", "docs/gone.md"]);
    std::fs::create_dir(harness.root.join("src")).unwrap();
    git(&harness.root, &["mv", "docs/moved.md", "src/moved.md"]);
    for committed in [false, true] {
        if committed {
            commits(&harness.root, "the rename");
        }
        assert_eq!(
            called_for(&asked(&harness, docs_and_src())),
            [(DOCS, vec!["docs/moved.md"]), (SRC, vec!["src/moved.md"])],
            "committed: {committed}"
        );
    }
}

#[test]
fn a_factory_that_names_no_paths_gets_every_check_for_any_change_and_none_for_no_change() {
    let harness = on_a_branch_after(&[]);
    let every = || {
        let none: [&str; 0] = [];
        let named_none = OperatorCheck::from(run_check("lint", "lint")).covers(none);
        vec![
            OperatorCheck::from(run_check("gate", "gate")),
            named_none.unwrap(),
        ]
    };
    let nothing = asked(&harness, every());
    assert_eq!((nothing.changed, nothing.checks.len()), (0, 0));
    assert!(
        nothing.in_words().contains("no check is called for"),
        "{}",
        nothing.in_words()
    );
    writes(&harness.root, GREETING, "changed\n");
    let needed = asked(&harness, every());
    assert_eq!(
        called_for(&needed),
        [("gate", vec![GREETING]), ("lint", vec![GREETING])]
    );
    assert!(needed.covered_by_no_check.is_empty());
}

#[test]
fn a_path_a_check_does_not_cover_never_calls_for_it() {
    let harness = on_a_branch_after(&[]);
    let but_prose = |check: OperatorCheck| check.does_not_cover(["**/*.md"]).unwrap();
    let checks = || {
        vec![
            but_prose(covering(SRC, "src/**")),
            but_prose(OperatorCheck::from(run_check("rest", "rest"))),
        ]
    };
    writes(&harness.root, "src/notes.md", "new\n");
    let needed = asked(&harness, checks());
    assert_eq!(called_for(&needed), []);
    assert_eq!(needed.covered_by_no_check, ["src/notes.md"]);
    writes(&harness.root, "src/a.rs", "new\n");
    let needed = asked(&harness, checks());
    assert_eq!(
        called_for(&needed),
        [(SRC, vec!["src/a.rs"]), ("rest", vec!["src/a.rs"])]
    );
    let json = serde_json::to_value(&needed).unwrap();
    assert_eq!(
        json["checks"][1]["does_not_cover"],
        serde_json::json!(["**/*.md"])
    );
    let words = needed.in_words();
    assert!(!words.contains("every change"), "{words}");
}

#[test]
fn what_the_default_branch_gained_and_the_branch_merged_is_not_its_change() {
    let harness = on_a_branch_after(&[]);
    writes(&harness.root, "docs/a.md", "new\n");
    commits(&harness.root, "the change");
    git(&harness.root, &["checkout", "-q", "main"]);
    writes(&harness.root, "src/lib.rs", "someone else's\n");
    commits(&harness.root, "landed meanwhile");
    git(&harness.root, &["push", "-q", "origin", "main"]);
    git(&harness.root, &["checkout", "-q", "work"]);
    let only_docs = [(DOCS, vec!["docs/a.md"])];
    assert_eq!(called_for(&asked(&harness, docs_and_src())), only_docs);
    git(&harness.root, &["merge", "-q", "--no-edit", "origin/main"]);
    assert_eq!(called_for(&asked(&harness, docs_and_src())), only_docs);
}

#[test]
fn a_pattern_that_does_not_parse_is_refused_with_the_name_of_its_check() {
    let refused = OperatorCheck::from(run_check(DOCS, DOCS))
        .covers(["docs/{a"])
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("\"docs/{a\"") && refused.contains("the check docs covers"),
        "{refused}"
    );
}
