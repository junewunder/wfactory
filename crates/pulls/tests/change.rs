#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use pulls::{Branch, Change, ChangeCheck, Check, Named, OwnChecks, change};
use serde_json::{Value, json};
use wf::{AnswerPart, CheckRecord, Checkout, DefaultBranch, Gh, Starting, Timestamp, ToolFn};

const ANSWER: &str = "answer";

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
}

fn at() -> Timestamp {
    "2026-01-02T05:00:00Z".parse().unwrap()
}

fn git_in(folder: &Path, args: &[&str]) -> String {
    let ran = Command::new("git")
        .args([
            "-c",
            "user.name=Ada",
            "-c",
            "user.email=ada@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(folder)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

fn open_pull_request(number: u64, branch: &str, commits: &[&str]) -> Value {
    let nodes: Vec<Value> = commits
        .iter()
        .map(|oid| json!({"commit": {"oid": oid}}))
        .collect();
    json!({
        "number": number, "headRefName": branch, "headRefOid": commits.last(),
        "headRepository": {"nameWithOwner": "o/r"},
        "commits": {"totalCount": commits.len(), "nodes": nodes},
    })
}

fn numbered(lines: std::ops::RangeInclusive<u32>) -> String {
    lines.map(|line| format!("line {line}\n")).collect()
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("gh");
        os::write_program(
            &program,
            format!("#!/bin/sh\nexec cat '{}/{ANSWER}'\n", dir.path().display()),
        )
        .unwrap();
        let mut gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(at()))
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        std::fs::create_dir(dir.path().join("state")).unwrap();
        let world = World { dir, gh };
        let top = world.dir.path();
        git_in(top, &["init", "-q", "-b", "main", "elsewhere"]);
        std::fs::write(world.elsewhere().join("lamp.txt"), numbered(1..=30)).unwrap();
        std::fs::write(world.elsewhere().join(".gitignore"), "*.log\n").unwrap();
        git_in(&world.elsewhere(), &["add", "-A"]);
        git_in(&world.elsewhere(), &["commit", "-q", "-m", "Start"]);
        git_in(top, &["clone", "-q", "elsewhere", "here"]);
        world.git(&["switch", "-q", "-c", "topic"]);
        world.open(&[]);
        world
    }

    fn elsewhere(&self) -> PathBuf {
        self.dir.path().join("elsewhere")
    }

    fn here(&self) -> PathBuf {
        self.dir.path().join("here")
    }

    fn git(&self, args: &[&str]) -> String {
        git_in(&self.here(), args)
    }

    fn open(&self, open: &[Value]) {
        let page = json!({
            "totalCount": open.len(), "pageInfo": {"hasNextPage": false, "endCursor": null},
            "nodes": open,
        });
        std::fs::write(
            self.dir.path().join(ANSWER),
            json!({"data": {"repository": {"pullRequests": page}}}).to_string(),
        )
        .unwrap();
    }

    fn commit_in(folder: &Path, files: &[(&str, &[u8])], subject: &str) -> String {
        for (path, content) in files {
            let path = folder.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        git_in(folder, &["add", "-A", "-f"]);
        git_in(folder, &["commit", "-q", "-m", subject]);
        git_in(folder, &["rev-parse", "HEAD"])
    }

    fn commits(&self, files: &[(&str, &[u8])], subject: &str) -> String {
        World::commit_in(&self.here(), files, subject)
    }

    fn lands(&self, files: &[(&str, &[u8])], subject: &str) -> String {
        World::commit_in(&self.elsewhere(), files, subject)
    }

    fn with<T>(&self, ask: impl FnOnce(&Checkout<'_>) -> T) -> T {
        ask(&Checkout {
            root: &self.here(),
            gh: &self.gh,
            state_dir: &self.dir.path().join("state"),
            default_branch: &DefaultBranch::default(),
            session: None,
            record: CheckRecord::none(),
            starting: &Starting::of(lane::Repo::new(self.here())),
        })
    }

    fn change(&self) -> Change {
        self.with(|checkout| change(checkout, None, &[])).unwrap()
    }

    fn named(&self, check: &Check) -> Vec<(String, String)> {
        self.change()
            .findings
            .into_iter()
            .filter(|finding| finding.check == *check)
            .map(|finding| (finding.named.what, finding.named.reason))
            .collect()
    }
}

fn names(commit: &str, named: &[(String, String)]) -> bool {
    named.iter().any(|(what, _)| what.contains(&commit[..9]))
}

#[test]
fn a_clean_branch_gets_one_line_with_its_commits_and_files() {
    let world = World::new();
    world.lands(&[("other.txt", b"other\n")], "Land something else");
    world.commits(&[("a.txt", b"a\n"), ("b.txt", b"b\n")], "Add two");
    world.commits(&[("c.txt", b"a heading\n=======\n")], "Add one");
    let change = world.change();
    let human = change.human();
    assert_eq!(human.lines().count(), 1, "{human}");
    assert!(human.contains("2 commits and 3 files"), "{human}");
    let landed = git_in(&world.elsewhere(), &["rev-parse", "HEAD"]);
    assert_eq!(change.branch.base_commit, landed, "the base is fetched");
}

#[test]
fn a_commit_of_the_local_default_branch_that_was_never_pushed_is_named_as_such() {
    let world = World::new();
    world.git(&["switch", "-q", "main"]);
    let unpushed = world.commits(&[("mine.txt", b"mine\n")], "Not for anyone yet");
    world.git(&["switch", "-q", "-C", "topic"]);
    let own = world.commits(&[("a.txt", b"a\n")], "Add a");
    let named = world.named(&Check::OnALocalBranch);
    assert_eq!(named.len(), 1, "{named:?}");
    assert!(names(&unpushed, &named) && !names(&own, &named));
    assert!(
        named[0].1.contains("never pushed to origin/main"),
        "{named:?}"
    );
}

#[test]
fn commits_of_the_default_branch_are_named_when_the_base_is_another() {
    let world = World::new();
    git_in(&world.elsewhere(), &["branch", "release"]);
    let landed = world.lands(&[("next.txt", b"next\n")], "For the next release");
    world.git(&["pull", "-q", "origin", "main"]);
    let change = world
        .with(|checkout| change(checkout, Some("release"), &[]))
        .unwrap();
    assert!(
        change.findings.is_empty(),
        "local main lacks it: {change:?}"
    );
    world.git(&["branch", "-f", "main", &landed]);
    let human = world
        .with(|checkout| pulls::change(checkout, Some("release"), &[]))
        .unwrap()
        .human();
    assert!(
        human.contains("also on origin/main, and not on origin/release"),
        "{human}"
    );
}

#[test]
fn a_clone_that_does_not_know_the_default_branch_says_its_commits_were_not_compared() {
    let world = World::new();
    git_in(&world.elsewhere(), &["branch", "release"]);
    world.git(&["switch", "-q", "main"]);
    world.commits(&[("mine.txt", b"mine\n")], "Not for anyone yet");
    world.git(&["switch", "-q", "-C", "topic"]);
    world.commits(&[("a.txt", b"a\n")], "Add a");
    world.git(&["config", "remote.origin.followRemoteHEAD", "never"]);
    world.git(&["remote", "set-head", "origin", "--delete"]);
    let human = || {
        world
            .with(|checkout| change(checkout, Some("release"), &[]))
            .unwrap()
            .human()
    };
    let unknown = human();
    assert!(
        unknown.contains("- not looked at: commits of the local default branch")
            && unknown.contains("git remote set-head origin --auto"),
        "{unknown}"
    );
    world.git(&["remote", "set-head", "origin", "--auto"]);
    let known = human();
    assert!(
        known.contains("also on the local branch main") && !known.contains("not looked at"),
        "{known}"
    );
}

#[test]
fn commits_of_the_branch_below_are_named_once_it_was_squashed_onto_the_base() {
    let world = World::new();
    let below = [
        world.commits(&[("below.txt", b"one\n")], "Below, first"),
        world.commits(&[("below.txt", b"one\ntwo\n")], "Below, second"),
    ];
    let own = world.commits(&[("own.txt", b"own\n")], "Own work");
    world.lands(&[("other.txt", b"other\n")], "Land something else");
    let squash = world.lands(&[("below.txt", b"one\ntwo\n")], "Below (#7)");
    let check = |world: &World| {
        let named = world.named(&Check::AlreadyOnTheBase);
        assert_eq!(named.len(), 2, "{named:?}");
        assert!(below.iter().all(|commit| names(commit, &named)));
        assert!(!names(&own, &named));
        for (_, reason) in &named {
            assert!(
                reason.contains(&squash[..9]) && reason.contains("Below (#7)"),
                "{reason}"
            );
        }
    };
    check(&world);
    world.lands(&[("below.txt", b"one\ntwo, changed later\n")], "Change it");
    check(&world);
    world.lands(&[("below.txt", b"one\ntwo\n")], "Change it back");
    world.git(&["fetch", "-q"]);
    world.git(&["merge", "-q", "-m", "Merge main", "origin/main"]);
    check(&world);
}

#[test]
fn each_of_two_squashed_branches_below_is_named_with_its_own_commit() {
    let world = World::new();
    let first = world.commits(&[("one.txt", b"one\n")], "One");
    let second = world.commits(&[("two.txt", b"two\n")], "Two");
    world.commits(&[("own.txt", b"own\n")], "Own work");
    world.lands(&[("one.txt", b"one\n")], "One (#7)");
    world.lands(&[("two.txt", b"two\n")], "Two (#8)");
    let named = world.named(&Check::AlreadyOnTheBase);
    assert_eq!(named.len(), 2, "{named:?}");
    for (commit, landed) in [(first, "One (#7)"), (second, "Two (#8)")] {
        assert!(
            named
                .iter()
                .any(|(what, reason)| what.contains(&commit[..9]) && reason.contains(landed)),
            "{named:?}"
        );
    }
}

#[test]
fn a_change_picked_onto_the_base_among_other_edits_is_named_and_one_reverted_there_is_not() {
    let world = World::new();
    let before = numbered(1..=30);
    let picked = before.replace("line 20\n", "line twenty\n");
    let own = world.commits(&[("own.txt", b"own\n")], "Own work");
    let copied = world.commits(&[("lamp.txt", picked.as_bytes())], "Name the lamp");
    let with_more = picked.replace("line 2\n", "line two\n");
    world.lands(&[("lamp.txt", with_more.as_bytes())], "Names");
    let named = world.named(&Check::AlreadyOnTheBase);
    assert!(names(&copied, &named) && !names(&own, &named), "{named:?}");
    world.lands(&[("lamp.txt", before.as_bytes())], "Revert the names");
    assert_eq!(world.named(&Check::AlreadyOnTheBase), []);
}

#[test]
fn a_squashed_branch_is_named_also_when_the_base_dropped_one_of_its_files_since() {
    let world = World::new();
    let files: [(&str, &[u8]); 2] = [("below.txt", b"below\n"), ("notes/7.txt", b"note\n")];
    let below = world.commits(&files, "Below");
    let own = world.commits(&[("own.txt", b"own\n")], "Own work");
    world.lands(&files, "Below (#7)");
    git_in(&world.elsewhere(), &["rm", "-q", "notes/7.txt"]);
    git_in(&world.elsewhere(), &["commit", "-q", "-m", "Collect notes"]);
    let named = world.named(&Check::AlreadyOnTheBase);
    assert!(names(&below, &named) && !names(&own, &named), "{named:?}");
}

#[test]
fn a_commit_that_takes_back_an_earlier_one_of_the_branch_is_not_on_the_base() {
    let world = World::new();
    world.commits(&[("a.txt", b"a\n"), ("own.txt", b"own\n")], "Add a");
    world.git(&["rm", "-q", "a.txt"]);
    world.git(&["commit", "-q", "-m", "Take a back"]);
    world.lands(&[("other.txt", b"other\n")], "Land something else");
    assert_eq!(world.change().findings, []);
}

#[test]
fn a_large_file_is_named_with_its_size_also_when_a_later_commit_removed_it() {
    let world = World::new();
    let large = vec![b'a'; 5_000_000];
    let added = world.commits(&[("dump.txt", &large)], "Add a dump");
    let named = world.named(&Check::Large);
    assert_eq!(
        named,
        [(String::from("dump.txt"), String::from("a file of 5.0 MB"))]
    );
    world.git(&["mv", "dump.txt", "moved.txt"]);
    world.git(&["commit", "-q", "-m", "Move the dump"]);
    let named = world.named(&Check::Large);
    assert_eq!(named.len(), 1, "one file, wherever it lies: {named:?}");
    assert_eq!(named[0].0, "moved.txt");
    world.git(&["rm", "-q", "moved.txt"]);
    world.git(&["commit", "-q", "-m", "Remove the dump"]);
    let named = world.named(&Check::Large);
    assert_eq!(named.len(), 1, "{named:?}");
    assert_eq!(named[0].0, "dump.txt");
    assert!(
        named[0].1.contains("5.0 MB") && named[0].1.contains(&added[..9]),
        "{named:?}"
    );
}

#[test]
fn a_large_file_of_the_base_that_the_branch_changes_and_restores_is_not_named() {
    let lock = "a line of the lock file\n".repeat(50_000);
    let edited = lock.replacen("a line", "one line", 1);
    let start = || {
        let world = World::new();
        world.lands(&[("package-lock.json", lock.as_bytes())], "Lock");
        world.git(&["pull", "-q", "origin", "main"]);
        world
    };
    let restore = |world: &World| {
        world.commits(&[("package-lock.json", lock.as_bytes())], "Restore it");
        world.commits(&[("a.txt", b"a\n")], "Add a");
    };
    let is_clean = |world: &World| {
        let human = world.change().human();
        assert_eq!(human.lines().count(), 1, "{human}");
    };

    let world = start();
    world.commits(&[("package-lock.json", edited.as_bytes())], "Edit it");
    restore(&world);
    is_clean(&world);

    let world = start();
    world.git(&["rm", "-q", "package-lock.json"]);
    world.git(&["commit", "-q", "-m", "Delete it"]);
    restore(&world);
    is_clean(&world);

    let world = start();
    world.git(&["mv", "package-lock.json", "away.json"]);
    world.git(&["commit", "-q", "-m", "Move it away"]);
    world.git(&["mv", "away.json", "package-lock.json"]);
    world.commits(&[("a.txt", b"a\n")], "Move it back, and add a");
    is_clean(&world);

    let world = start();
    world.commits(&[("package-lock.json", edited.as_bytes())], "Edit it");
    restore(&world);
    git_in(&world.elsewhere(), &["rm", "-q", "package-lock.json"]);
    git_in(&world.elsewhere(), &["commit", "-q", "-m", "Drop the lock"]);
    world.git(&["fetch", "-q"]);
    world.git(&["merge", "-q", "-m", "Merge main", "origin/main"]);
    is_clean(&world);
}

#[test]
fn files_that_do_not_belong_are_named_when_everything_is_committed() {
    let world = World::new();
    world.lands(
        &[
            ("run.sh", b"#!/bin/sh\n"),
            ("spaced.txt", b"a b\nc\n"),
            ("both.sh", b"a\n"),
        ],
        "More files",
    );
    world.git(&["pull", "-q", "origin", "main"]);
    let marks = format!("a\n{} HEAD\nb\n", "<".repeat(7));
    let executable = |path: &str| {
        os::write_program(
            world.here().join(path),
            std::fs::read(world.here().join(path)).unwrap(),
        )
        .unwrap();
    };
    executable("run.sh");
    std::fs::write(world.here().join("both.sh"), "a \n").unwrap();
    executable("both.sh");
    std::os::unix::fs::symlink("/etc/hosts", world.here().join("hosts")).unwrap();
    std::os::unix::fs::symlink("lamp.txt", world.here().join("near")).unwrap();
    world.commits(
        &[
            ("merged.txt", marks.as_bytes()),
            ("logo.bin", b"\0\x01\x02"),
            ("spaced.txt", b"a  b\r\nc\n\n"),
            ("out/run.log", b"ran\n"),
        ],
        "Add everything",
    );
    assert_eq!(world.git(&["status", "--porcelain"]), "");
    let change = world.change();
    let named: Vec<(&Check, &str, &str)> = change
        .findings
        .iter()
        .map(|finding| {
            let Named { what, reason } = &finding.named;
            (&finding.check, what.as_str(), reason.as_str())
        })
        .collect();
    assert_eq!(
        named,
        [
            (
                &Check::ConflictMarkers,
                "merged.txt",
                "holds conflict markers, the first in line 2"
            ),
            (&Check::Binary, "logo.bin", "a binary file of 3 bytes"),
            (
                &Check::LeadsOut,
                "hosts",
                "a link that leads out of the repository, to /etc/hosts"
            ),
            (
                &Check::OnlyWhiteSpaceOrMode,
                "both.sh",
                "differs only in white space and in its mode, 100644 to 100755"
            ),
            (
                &Check::OnlyWhiteSpaceOrMode,
                "run.sh",
                "differs only in its mode, 100644 to 100755"
            ),
            (
                &Check::OnlyWhiteSpaceOrMode,
                "spaced.txt",
                "differs only in white space"
            ),
            (
                &Check::Ignored,
                "out/run.log",
                "added although the repository ignores it, by *.log in .gitignore:1"
            ),
        ]
    );
    let human = change.human();
    assert!(human.contains("7 things that may not belong"), "{human}");
    assert_eq!(human.lines().count(), 8, "{human}");
}

#[test]
fn commits_of_another_open_pull_request_are_named_and_those_of_its_own_are_not() {
    let world = World::new();
    let below = world.commits(&[("below.txt", b"below\n")], "Below");
    let own = world.commits(&[("own.txt", b"own\n")], "Own work");
    world.open(&[
        open_pull_request(7, "below", &[&below]),
        open_pull_request(8, "topic", &[&below, &own]),
    ]);
    let named = world.named(&Check::OnAnOpenPullRequest);
    assert_eq!(named.len(), 1, "{named:?}");
    assert!(names(&below, &named));
    assert_eq!(named[0].1, "also on the open pull request #7");
}

#[test]
fn without_github_or_the_remote_the_rest_is_still_said_and_what_is_missing_too() {
    let world = World::new();
    world.commits(&[("run.log", b"ran\n")], "Add a log");
    std::fs::remove_file(world.dir.path().join(ANSWER)).unwrap();
    std::fs::rename(world.elsewhere(), world.dir.path().join("gone")).unwrap();
    let human = world.change().human();
    assert!(human.contains("- run.log: added although"), "{human}");
    assert!(
        human.contains("- not looked at: what origin/main got since"),
        "{human}"
    );
    assert!(
        human.contains("- not looked at: commits of open pull requests"),
        "{human}"
    );
}

#[test]
fn many_files_named_for_one_reason_are_cut_and_counted() {
    let world = World::new();
    let paths: Vec<String> = (0..30).map(|at| format!("out/{at}.log")).collect();
    let files: Vec<(&str, &[u8])> = paths
        .iter()
        .map(|path| (path.as_str(), b"ran\n".as_slice()))
        .collect();
    world.commits(&files, "Add everything");
    let change = world.change();
    assert_eq!(change.findings.len(), 30);
    let human = change.human();
    assert_eq!(human.lines().count(), 22, "{human}");
    assert!(human.contains("- and 10 more"), "{human}");
}

struct Lamps;

fn no_lamp_outside_docs(branch: &Branch) -> Result<Vec<Named>, String> {
    Ok(branch
        .files
        .iter()
        .filter(|file| file.path.ends_with(".lamp") && !file.path.starts_with("docs/"))
        .map(|file| Named {
            what: file.path.clone(),
            reason: String::from("lamps belong in docs"),
        })
        .collect())
}

fn cannot_look(_: &Branch) -> Result<Vec<Named>, String> {
    Err(String::from("the lamp list is gone"))
}

impl OwnChecks for Lamps {
    const CHECKS: &'static [ChangeCheck] = &[
        ChangeCheck {
            name: "lamps",
            look: no_lamp_outside_docs,
        },
        ChangeCheck {
            name: "lamp list",
            look: cannot_look,
        },
    ];
}

#[test]
fn a_factory_adds_checks_of_its_own_to_the_list() {
    let world = World::new();
    world.commits(&[("a.lamp", b"a\n"), ("docs/b.lamp", b"b\n")], "Add lamps");
    let ToolFn::WithData(tool) = pulls::tool_with::<Lamps>().call else {
        panic!("the tool needs no unit");
    };
    let answer = world
        .with(|checkout| tool.call(checkout, &json!({"verb": "change"})))
        .unwrap();
    let [AnswerPart::Own(said)] = answer.parts() else {
        panic!("change gives its own words alone: {answer:?}");
    };
    assert!(said.contains("- a.lamp: lamps belong in docs"), "{said}");
    assert!(!said.contains("docs/b.lamp"), "{said}");
    assert!(
        said.contains("- not looked at: lamp list: the lamp list is gone"),
        "{said}"
    );
}
