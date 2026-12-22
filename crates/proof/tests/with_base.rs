#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use proof::{WithBase, with_base};
use support::Fixture;

const AFTER_THE_LATE_WRITE: Duration = Duration::from_millis(1500);
const LISTS_FILES: &str = "for f in $(git ls-files); do echo \"$f=$(cat $f)\"; done > \"$OUT\"";

trait Runs {
    fn runs_in(&self, dir: &Path, paths: &[&str], script: &str) -> anyhow::Result<u8>;
    fn runs(&self, paths: &[&str], script: &str) -> anyhow::Result<u8>;
    fn saw(&self) -> String;
    fn refused(&self, paths: &[&str]) -> String;
}

impl Runs for Fixture {
    fn runs_in(&self, dir: &Path, paths: &[&str], script: &str) -> anyhow::Result<u8> {
        let out = self.dir.path().join("out");
        let script = format!("OUT='{}'\n{script}", out.display());
        with_base(
            dir,
            &WithBase {
                base: "base",
                paths: &paths.iter().map(OsString::from).collect::<Vec<_>>(),
                command: &["sh", "-c", &script].map(OsString::from),
            },
        )
    }

    fn runs(&self, paths: &[&str], script: &str) -> anyhow::Result<u8> {
        self.runs_in(&self.root(), paths, script)
    }

    fn saw(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("out")).unwrap()
    }

    fn refused(&self, paths: &[&str]) -> String {
        let before = self.state();
        let error = self.runs(paths, "echo ran > \"$OUT\"").unwrap_err();
        assert_eq!(self.state(), before);
        assert!(!self.dir.path().join("out").exists(), "the command ran");
        format!("{error:#}")
    }
}

#[test]
fn a_named_path_is_the_bases_the_others_are_the_candidates_and_an_added_one_is_absent() {
    let fixture = Fixture::new(
        &[("src", "old"), ("tests/kept", "old"), ("tests/gone", "old")],
        &[
            ("src", "new"),
            ("tests/kept", "new"),
            ("tests/added/deep", "new"),
        ],
    );
    let before = fixture.state();
    let script = format!("{LISTS_FILES}; test -e tests/added && exit 9; exit 0");
    assert_eq!(fixture.runs(&["tests"], &script).unwrap(), 0);
    assert_eq!(fixture.saw(), "src=new\ntests/gone=old\ntests/kept=old\n");
    assert_eq!(fixture.state(), before);
    assert_eq!(before.3, "");
}

#[test]
fn paths_and_the_command_are_relative_to_the_directory_and_never_patterns() {
    let fixture = Fixture::new(
        &[("sub/a", "old"), ("sub/[a]", "old"), ("a", "old")],
        &[("sub/a", "new"), ("sub/[a]", "new"), ("a", "new")],
    );
    let ran = fixture.runs_in(
        &fixture.root().join("sub"),
        &["[a]"],
        "cat a '[a]' ../a > \"$OUT\"",
    );
    assert_eq!(ran.unwrap(), 0);
    assert_eq!(fixture.saw(), "newoldnew");
}

#[test]
fn whatever_the_command_does_to_the_tree_and_index_is_undone_and_its_status_kept() {
    let fixture = Fixture::new(
        &[("a", "old"), ("b", "old"), ("was/there", "old")],
        &[("a", "new"), ("b", "new"), (".gitignore", "was\nbuilt\n")],
    );
    fixture.writes("built/before", "kept");
    let before = fixture.state();
    let script = "echo x > a; git rm -qf b; echo x > c; git add c; mkdir -p d/e; echo x > d/e/f; git init -q nested; echo x > was/output; git update-index --assume-unchanged a; exit 3";
    assert_eq!(fixture.runs(&["a", "was"], script).unwrap(), 3);
    assert_eq!(fixture.state(), before);
}

#[test]
fn a_file_and_a_directory_that_trade_places_are_put_back() {
    for (base, candidate) in [("it", "it/inside"), ("it/inside", "it")] {
        let fixture = Fixture::new(&[(base, "old")], &[(candidate, "new")]);
        let before = fixture.state();
        assert_eq!(fixture.runs(&["it"], LISTS_FILES).unwrap(), 0);
        assert_eq!(fixture.saw(), format!("{base}=old\n"));
        assert_eq!(fixture.state(), before);
    }
}

#[test]
fn an_ignored_or_unnamed_file_in_the_way_is_refused_and_kept() {
    let ignores = (".gitignore", "local\n");
    let fixture = Fixture::new(&[("local", "old")], &[ignores]);
    fixture.writes("local", "mine");
    assert!(
        fixture
            .refused(&["local"])
            .contains("would overwrite local")
    );

    let fixture = Fixture::new(&[("it", "old")], &[ignores, ("it/inside", "new")]);
    fixture.writes("it/local", "mine");
    assert!(fixture.refused(&["it"]).contains("holding it/local"));

    let fixture = Fixture::new(&[("it/inside", "old")], &[("it", "new")]);
    assert!(fixture.refused(&["it/inside"]).contains("name it too"));
}

#[test]
fn a_tree_that_is_not_clean_is_refused_even_when_git_was_told_not_to_look() {
    let files = [("a", "old"), ("b", "same")];
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let fixture = Fixture::new(&files, &[("a", "new"), ("b", "same")]);
        fixture.git(&["update-index", flag, "b"]);
        fixture.writes("b", "mine");
        assert!(
            fixture
                .refused(&["a"])
                .contains("not to look for changes in b")
        );
    }
    let fixture = Fixture::new(&files, &[("a", "new"), ("b", "same")]);
    fixture.git(&["config", "status.showUntrackedFiles", "no"]);
    fixture.writes("untracked", "mine");
    assert!(fixture.refused(&["a"]).contains("?? untracked"));
}

#[test]
fn a_path_neither_side_has_is_refused() {
    let fixture = Fixture::new(&[("a", "old")], &[("a", "new")]);
    assert!(fixture.refused(&["a", "typo"]).contains("typo"));
}

#[test]
fn a_command_that_cannot_start_or_dies_of_a_signal_has_no_status_and_the_tree_is_put_back() {
    let fixture = Fixture::new(&[("a", "old")], &[("a", "new")]);
    let before = fixture.state();
    assert!(fixture.runs(&["a"], "kill -9 $$").is_err());
    assert_eq!(fixture.state(), before);
    let absent = with_base(
        &fixture.root(),
        &WithBase {
            base: "base",
            paths: &["a".into()],
            command: &["./absent".into()],
        },
    );
    assert!(format!("{:#}", absent.unwrap_err()).contains("cannot start ./absent"));
    assert_eq!(fixture.state(), before);
}

#[test]
fn a_process_the_command_leaves_behind_is_ended_before_the_tree_is_put_back() {
    let fixture = Fixture::new(&[("a", "old")], &[("a", "new")]);
    let before = fixture.state();
    for (ends, status) in [
        ("exit 0", Some(0)),
        ("exit 3", Some(3)),
        ("kill -9 $$", None),
    ] {
        let script = format!("(trap '' TERM; sleep 1; echo late > a) >/dev/null 2>&1 & {ends}");
        assert_eq!(fixture.runs(&["a"], &script).ok(), status);
        assert_eq!(fixture.state(), before);
        std::thread::sleep(AFTER_THE_LATE_WRITE);
        assert_eq!(fixture.state(), before, "a process outlived {ends}");
    }
}

#[test]
fn a_command_that_moves_head_gets_no_status_and_the_files_are_still_put_back() {
    for (script, moved_to) in [
        ("git checkout -qf base", "HEAD"),
        ("git checkout -qf -b other", "refs/heads/other"),
    ] {
        let fixture = Fixture::new(&[("a", "old")], &[("a", "new")]);
        let before = fixture.everything();
        let said = format!("{:#}", fixture.runs(&["a"], script).unwrap_err());
        assert!(
            said.contains("moved HEAD") && said.contains(moved_to),
            "{said}"
        );
        assert_eq!(fixture.everything(), before);
    }
}
