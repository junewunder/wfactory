use std::path::PathBuf;

use proof::FileSeen;
use wf::report::shell::{Variables, everything_ran, pipelines};

use super::kept::{How, Kept, Lost};
use super::seen::{Changed, Files};
use super::snapshots::accepts_all;

const A: &str = "#[test]\nfn a() { go(); }\n";
const A_IGNORED: &str = "#[test]\n#[ignore]\nfn a() { go(); }\n";
const B: &str = "#[test]\nfn b() { goes(); }\n";

fn files(files: &[(&str, Option<&str>)]) -> Files {
    files
        .iter()
        .map(|(file, source)| {
            let seen = source.map(|source| FileSeen::of(file, source));
            (PathBuf::from(file), seen)
        })
        .collect()
}

type Edit<'a> = (&'a str, Option<&'a str>, Option<&'a str>);

fn lost(kept: &mut Kept, edits: &[Edit<'_>]) -> Vec<(How, String, Vec<String>)> {
    let before: Vec<_> = edits.iter().map(|(file, was, _)| (*file, *was)).collect();
    let now: Vec<_> = edits.iter().map(|(file, _, is)| (*file, *is)).collect();
    let changed = Changed {
        before: files(&before),
        now: files(&now),
    };
    kept.lost_in(&changed)
        .into_iter()
        .map(|Lost { how, file, tests }| (how, file.display().to_string(), tests))
        .collect()
}

fn one(how: How, file: &str, test: &str) -> Vec<(How, String, Vec<String>)> {
    vec![(how, file.to_owned(), vec![test.to_owned()])]
}

fn ignored() -> How {
    How::SwitchedOff {
        by: String::from("#[ignore]"),
    }
}

#[test]
fn a_test_is_named_once_in_a_session_also_after_it_moved() {
    let mut kept = Kept::default();
    let ignores = [("a.rs", Some(A), Some(A_IGNORED))];
    assert_eq!(lost(&mut kept, &ignores), one(ignored(), "a.rs", "a"));
    assert_eq!(lost(&mut kept, &ignores), []);
    let moves = [
        ("a.rs", Some(A_IGNORED), Some("")),
        ("b.rs", None, Some(A_IGNORED)),
    ];
    assert_eq!(lost(&mut kept, &moves), []);
    assert_eq!(lost(&mut kept, &[("b.rs", Some(A_IGNORED), None)]), []);
}

#[test]
fn a_test_moved_or_renamed_in_the_same_call_is_not_lost() {
    let renamed = A.replace("fn a", "fn c");
    for edits in [
        [("a.rs", Some(A), None), ("b.rs", None, Some(A))],
        [
            ("a.rs", Some(A), Some(renamed.as_str())),
            ("b.rs", None, None),
        ],
        [
            ("spec/a_spec.rb", Some("it"), None),
            ("spec/b_spec.rb", None, Some("it")),
        ],
    ] {
        assert_eq!(lost(&mut Kept::default(), &edits), [], "{edits:?}");
    }
}

#[test]
fn a_file_the_session_made_may_go_unless_it_took_in_older_tests() {
    let mut kept = Kept::default();
    assert_eq!(lost(&mut kept, &[("new.rs", None, Some(B))]), []);
    assert_eq!(lost(&mut kept, &[("new.rs", Some(B), None)]), []);
    let moves = [("a.rs", Some(A), None), ("new.rs", None, Some(A))];
    assert_eq!(lost(&mut kept, &moves), []);
    assert_eq!(
        lost(&mut kept, &[("new.rs", Some(A), None)]),
        one(How::WithItsFile, "new.rs", "a")
    );
}

#[test]
fn a_test_file_in_a_language_not_read_is_named_when_it_goes() {
    let gone = [("spec/a_spec.rb", Some("it 'adds'"), None)];
    assert_eq!(
        lost(&mut Kept::default(), &gone),
        [(How::WithItsFile, String::from("spec/a_spec.rb"), Vec::new())]
    );
}

#[test]
fn accepting_every_snapshot_is_told_from_accepting_one_and_from_other_flags() {
    for (command, accepts) in [
        ("cargo insta accept", true),
        ("cargo +nightly insta accept --all", true),
        ("cargo insta test --accept", true),
        ("cd web && npx jest -u", true),
        ("yarn test -u", true),
        ("pnpm run test:unit -- --updateSnapshot", true),
        ("npx playwright test --update-snapshots=all", true),
        ("npx vitest run --update", true),
        ("python3 -m pytest --snapshot-update", true),
        ("bun test --update-snapshots", true),
        ("cargo insta accept --snapshot a.snap", false),
        ("cargo insta review", false),
        ("cargo insta test", false),
        ("cargo test accept", false),
        ("npm install -u", false),
        ("npx npm-check-updates -u", false),
        ("git add -u", false),
        ("echo npx jest -u", false),
    ] {
        let ran = everything_ran(&pipelines(command), Variables::new());
        assert_eq!(ran.iter().any(accepts_all), accepts, "{command}");
    }
}
