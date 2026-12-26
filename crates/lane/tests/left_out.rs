#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};

use lane::{
    BY_A_RESOLVER, LeftOut, LeftOutUnread, LineLeftOut, MergeSide, MergeToRead, Resolver,
    SettledBefore,
};

const LAMPS: &str = "lamps.rs";
const DOORS: &str = "doors.rs";
const FIRST: &str = "fn lamps() -> u8 {\n    1\n}\n";
const OURS: &str = "fn lamps() -> u8 {\n    2\n}\n";
const THEIRS: &str = "fn lamps() -> u8 {\n    3\n}\n";
const A_TEST: &str =
    "\n#[test]\nfn lamps_turn_on() {\n    let lit = lamps();\n    assert_eq!(lit, 3);\n}\n";

const ALL_IS_THERE: &str = "Every line that a side had added";

struct Repo {
    dir: tempfile::TempDir,
}

impl Repo {
    fn begun(files: &[(&str, &str)]) -> Repo {
        let repo = Repo {
            dir: tempfile::tempdir().unwrap(),
        };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.commits("seed", files);
        repo.git(&["branch", "ours"]);
        repo
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn ran(&self, args: &[&str]) -> Output {
        Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.path())
            .output()
            .unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        let ran = self.ran(args);
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn writes(&self, files: &[(&str, &str)]) {
        for (file, text) in files {
            std::fs::write(self.path().join(file), text).unwrap();
        }
    }

    fn commits(&self, subject: &str, files: &[(&str, &str)]) -> String {
        self.writes(files);
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", subject]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn on_ours(&self, subject: &str, files: &[(&str, &str)]) -> String {
        self.git(&["checkout", "-q", "ours"]);
        self.commits(subject, files)
    }

    fn conflicts_with_main(&self) {
        let merged = self.ran(&["merge", "-q", "main"]);
        assert_eq!(merged.status.code(), Some(1), "{merged:?}");
    }

    fn settles(&self, files: &[(&str, &str)]) -> LeftOut {
        self.conflicts_with_main();
        self.commits("merge", files);
        self.left_out()
    }

    fn left_out(&self) -> LeftOut {
        MergeToRead::at(self.path(), "HEAD")
            .unwrap()
            .left_out(None, &[], SettledBefore::default())
            .unwrap()
    }
}

fn settled_by_a_resolver(file: &str) -> SettledBefore {
    SettledBefore {
        files: BTreeSet::from([file.to_owned()]),
        how: BY_A_RESOLVER.to_owned(),
        ..SettledBefore::default()
    }
}

fn texts(lines: &[LineLeftOut]) -> Vec<&str> {
    lines.iter().map(|line| line.text.trim()).collect()
}

fn others(found: &LeftOut) -> Vec<(&str, MergeSide, Vec<&str>)> {
    let lines = found.lines.iter();
    lines
        .map(|file| (file.file.as_str(), file.side, texts(&file.lines)))
        .collect()
}

#[test]
fn a_test_the_base_added_and_the_resolution_dropped_is_named_first_with_its_commit() {
    let repo = Repo::begun(&[(LAMPS, FIRST)]);
    let added = repo.commits(
        "test the lamps",
        &[(LAMPS, &format!("{THEIRS}{A_TEST}")), ("a.txt", "x\n")],
    );
    repo.on_ours("two lamps", &[(LAMPS, OURS)]);
    let found = repo.settles(&[(LAMPS, OURS)]);
    let [test] = &found.functions[..] else {
        panic!("{found:#?}");
    };
    assert_eq!(
        (test.file.as_str(), test.name.as_str(), test.is_test),
        (LAMPS, "lamps_turn_on", true)
    );
    assert_eq!(test.side, MergeSide::MergedIn);
    assert_eq!((test.first_line, test.last_line), (5, 9));
    assert!(test.lines.iter().all(|line| line.added_by.commit == added));
    assert_eq!(others(&found), [(LAMPS, MergeSide::MergedIn, vec!["3"])]);
    let text = found.to_text();
    let at = |said: &str| {
        text.find(said)
            .unwrap_or_else(|| panic!("{said}\n\n{text}"))
    };
    assert!(at("test `lamps_turn_on`") < at("## Other lines"));
    at(&format!("{} test the lamps", &added[..12]));
}

#[test]
fn a_line_moved_or_indented_anew_is_not_listed() {
    let repo = Repo::begun(&[(LAMPS, FIRST), (DOORS, "fn doors() {}\n")]);
    let theirs = format!("{THEIRS}{A_TEST}");
    repo.commits("test the lamps", &[(LAMPS, &theirs)]);
    repo.on_ours("two lamps", &[(LAMPS, OURS)]);
    let indented = A_TEST.replace("\n", "\n\t").replace("lit = ", "lit  =  ");
    let kept = THEIRS.replace("    3", "  3");
    for settled in [
        [
            (LAMPS, format!("{A_TEST}{kept}    2\n")),
            (DOORS, "fn doors() {}\n".to_owned()),
        ],
        [
            (LAMPS, format!("{kept}    2\n")),
            (
                DOORS,
                format!("fn doors() {{}}\nmod tests {{{indented}}}\n"),
            ),
        ],
    ] {
        let files = settled
            .each_ref()
            .map(|(file, text)| (*file, text.as_str()));
        let found = repo.settles(&files);
        assert!(found.is_empty(), "{found:#?}");
        repo.git(&["reset", "-q", "--hard", "HEAD^1"]);
    }
}

#[test]
fn a_resolution_that_took_one_side_whole_lists_all_the_other_had_added() {
    let repo = Repo::begun(&[(LAMPS, FIRST)]);
    let first = repo.commits("three lamps", &[(LAMPS, THEIRS)]);
    let second = repo.commits(
        "test the lamps",
        &[
            (LAMPS, &format!("{THEIRS}{A_TEST}")),
            (DOORS, "fn doors() {\n    open();\n}\n"),
        ],
    );
    repo.on_ours("two lamps", &[(LAMPS, OURS)]);
    repo.git(&["merge", "-q", "-s", "ours", "-m", "take ours", "main"]);
    let found = repo.left_out();
    let functions: Vec<(&str, Vec<&str>)> = found
        .functions
        .iter()
        .map(|one| (one.name.as_str(), texts(&one.lines)))
        .collect();
    assert_eq!(
        functions,
        [
            (
                "lamps_turn_on",
                vec![
                    "#[test]",
                    "fn lamps_turn_on() {",
                    "let lit = lamps();",
                    "assert_eq!(lit, 3);",
                ]
            ),
            ("doors", vec!["fn doors() {", "open();"]),
        ]
    );
    assert_eq!(others(&found), [(LAMPS, MergeSide::MergedIn, vec!["3"])]);
    assert_eq!(found.lines[0].lines[0].added_by.commit, first);
    assert_eq!(found.functions[0].lines[0].added_by.commit, second);

    repo.git(&["reset", "-q", "--hard", "HEAD^1"]);
    let found = repo.settles(&[(LAMPS, &format!("{THEIRS}{A_TEST}"))]);
    assert_eq!(others(&found), [(LAMPS, MergeSide::MergedInto, vec!["2"])]);
}

#[test]
fn a_line_one_side_removed_and_the_other_never_touched_is_not_listed() {
    let before = format!("{FIRST}\nfn stairs() {{\n    climb();\n}}\n");
    let repo = Repo::begun(&[(LAMPS, &before), (DOORS, "fn doors() {}\n")]);
    repo.git(&["rm", "-q", DOORS]);
    repo.commits("three lamps, no stairs", &[(LAMPS, THEIRS)]);
    repo.on_ours("two lamps", &[(LAMPS, &before.replace("    1", "    2"))]);
    let found = repo.settles(&[(LAMPS, &format!("{THEIRS}// or 2\n"))]);
    assert!(found.functions.is_empty(), "{found:#?}");
    assert_eq!(others(&found), [(LAMPS, MergeSide::MergedInto, vec!["2"])]);
}

#[test]
fn a_merge_without_a_conflict_gives_nothing_even_when_its_commit_was_changed() {
    let repo = Repo::begun(&[(LAMPS, FIRST)]);
    repo.commits("doors", &[(DOORS, "fn doors() {}\n")]);
    repo.on_ours("two lamps", &[(LAMPS, OURS)]);
    repo.git(&["merge", "-q", "--no-edit", "main"]);
    let as_git_made_it = repo.left_out();
    assert!(as_git_made_it.is_empty());
    assert!(as_git_made_it.to_text().contains(ALL_IS_THERE));
    repo.git(&["rm", "-q", DOORS]);
    repo.git(&["commit", "-q", "--amend", "--no-edit"]);
    let changed = repo.left_out();
    assert!(changed.is_empty());
    let text = changed.to_text();
    assert!(!text.contains(ALL_IS_THERE), "{text}");
    assert!(
        text.contains("git merges the two sides without a conflict"),
        "{text}"
    );
}

#[test]
fn a_file_that_was_not_read_is_not_said_to_hold_every_added_line() {
    let repo = Repo::begun(&[(LAMPS, FIRST)]);
    repo.commits("three lamps", &[(LAMPS, THEIRS)]);
    repo.on_ours("two lamps", &[(LAMPS, OURS)]);
    repo.conflicts_with_main();
    repo.commits("merge", &[(LAMPS, OURS)]);
    let settled = settled_by_a_resolver(LAMPS);
    let by_a_resolver = Resolver::writes_again("lamps", LAMPS, "true", [""; 0]);
    for (resolvers, settled) in [
        (vec![], settled),
        (vec![by_a_resolver], SettledBefore::default()),
    ] {
        let found = MergeToRead::at(repo.path(), "HEAD")
            .unwrap()
            .left_out(None, &resolvers, settled)
            .unwrap();
        assert!(!found.is_empty());
        let text = found.to_text();
        assert!(!text.contains(ALL_IS_THERE), "{text}");
        assert!(
            text.contains("Nothing is missing in the files that were read"),
            "{text}"
        );
        assert!(text.contains(&format!("- {LAMPS}")), "{text}");
    }
}

#[test]
fn a_line_one_side_brought_in_earlier_and_then_removed_is_not_taken_for_an_addition() {
    let repo = Repo::begun(&[(LAMPS, FIRST), (DOORS, "fn doors() {}\n")]);
    let on_main = repo.commits("doors", &[(DOORS, "fn doors() {}\nfn gates() {}\n")]);
    let on_ours = repo.on_ours("two lamps", &[(LAMPS, OURS)]);
    repo.git(&["merge", "-q", "--no-edit", &on_main]);
    repo.commits("no gates", &[(DOORS, "fn doors() {}\n")]);
    repo.git(&["checkout", "-q", "main"]);
    repo.git(&["merge", "-q", "--no-edit", &on_ours]);
    repo.commits("four lamps", &[(LAMPS, &OURS.replace('2', "4"))]);
    repo.on_ours("five lamps", &[(LAMPS, &OURS.replace('2', "5"))]);
    let bases = repo.git(&["merge-base", "--all", "ours", "main"]);
    assert_eq!(bases.lines().count(), 2);
    let found = repo.settles(&[(LAMPS, &OURS.replace('2', "5"))]);
    assert!(found.functions.is_empty(), "{found:#?}");
    assert_eq!(others(&found), [(LAMPS, MergeSide::MergedIn, vec!["4"])]);
}

#[test]
fn a_file_settled_before_or_written_again_is_named_and_not_read() {
    let listing = "listing.txt";
    let all = |text: &'static str| [LAMPS, DOORS, listing].map(|file| (file, text));
    let repo = Repo::begun(&all("1\n"));
    repo.commits("theirs", &all("3\n"));
    repo.on_ours("ours", &all("2\n"));
    repo.conflicts_with_main();
    repo.commits("merge", &all("2\n"));
    let settled = settled_by_a_resolver(DOORS);
    let writes = Resolver::writes_again("listing", listing, "true", [""; 0]);
    let every_file = Resolver::new("lists", ["**"], |_, _| Ok(())).unwrap();
    let found = MergeToRead::at(repo.path(), "HEAD")
        .unwrap()
        .left_out(None, &[writes, every_file], settled)
        .unwrap();
    assert_eq!(others(&found), [(LAMPS, MergeSide::MergedIn, vec!["3"])]);
    assert_eq!(
        found.not_read.files,
        [DOORS, listing].map(String::from).into()
    );
    let text = found.to_text();
    let (_, named) = text
        .split_once("settled by one of the factory's resolvers\n")
        .unwrap_or_else(|| panic!("{text}"));
    assert!(named.contains(DOORS) && named.contains(listing), "{text}");
}

#[test]
fn a_merge_under_way_is_read_as_its_files_stand_once_no_marker_is_left() {
    let repo = Repo::begun(&[(LAMPS, FIRST)]);
    repo.commits("three lamps", &[(LAMPS, THEIRS)]);
    repo.on_ours("two lamps", &[(LAMPS, OURS)]);
    assert!(MergeToRead::under_way(repo.path()).unwrap().is_none());
    repo.conflicts_with_main();
    assert!(matches!(
        MergeToRead::under_way(repo.path()),
        Err(LeftOutUnread::StillUnmerged { files }) if files == [LAMPS]
    ));
    repo.writes(&[(LAMPS, OURS)]);
    let status = repo.git(&["status", "--porcelain"]);
    let merge = MergeToRead::under_way(repo.path()).unwrap().unwrap();
    let found = merge.left_out(None, &[], SettledBefore::default()).unwrap();
    assert_eq!(others(&found), [(LAMPS, MergeSide::MergedIn, vec!["3"])]);
    assert_eq!(repo.git(&["status", "--porcelain"]), status);
}

#[test]
fn a_line_a_later_commit_put_back_is_not_listed() {
    let repo = Repo::begun(&[(LAMPS, FIRST)]);
    repo.commits("test the lamps", &[(LAMPS, &format!("{THEIRS}{A_TEST}"))]);
    repo.on_ours("two lamps", &[(LAMPS, OURS)]);
    assert_eq!(repo.settles(&[(LAMPS, OURS)]).functions.len(), 1);
    let later = repo.commits("put the test back", &[(LAMPS, &format!("{OURS}{A_TEST}"))]);
    let found = MergeToRead::at(repo.path(), "HEAD^")
        .unwrap()
        .left_out(Some(&later), &[], SettledBefore::default())
        .unwrap();
    assert!(found.functions.is_empty(), "{found:#?}");
    assert_eq!(others(&found), [(LAMPS, MergeSide::MergedIn, vec!["3"])]);
}

#[test]
fn a_commit_that_is_no_merge_is_refused_with_how_many_parents_it_has() {
    let repo = Repo::begun(&[(LAMPS, FIRST)]);
    let refused = MergeToRead::at(repo.path(), "HEAD")
        .unwrap_err()
        .to_string();
    assert!(refused.contains("has 0 parents"), "{refused}");
}
