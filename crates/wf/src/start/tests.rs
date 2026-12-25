mod work;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime};

use jiff::{SignedDuration, Timestamp};
use test_services::MadeOnce;

use super::{
    BRANCH, DEFAULT_START_TEXT_BYTES, DISTANCE, LINES_WAIT, Says, Start, StartLine, StartText,
    UNCOMMITTED, Why, ask,
};

const COMMITTED_AT: i64 = 1_700_000_000;
const LONG: Duration = Duration::from_secs(120);
const NAP: Duration = Duration::from_secs(20);
const FOUR_MINUTES: SignedDuration = SignedDuration::from_mins(4);
const A_WEEK: SignedDuration = SignedDuration::from_hours(7 * 24);

fn after(age: SignedDuration) -> Timestamp {
    Timestamp::from_second(COMMITTED_AT).unwrap() + age
}

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        static CLONED: MadeOnce = MadeOnce::new();
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        CLONED
            .put_in(world.dir.path(), |dir| {
                let made = World::cloned();
                for folder in ["seed", "origin.git", "work"] {
                    std::fs::rename(made.at(folder), dir.join(folder)).unwrap();
                }
                let origin = dir.join("origin.git").display().to_string();
                made.git(
                    &dir.join("work").display().to_string(),
                    &["remote", "set-url", "origin", &origin],
                );
            })
            .unwrap();
        world
    }

    fn cloned() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        world.git("", &["init", "-q", "-b", "main", "seed"]);
        world.commits("seed", "greeting.txt", "hello");
        world.git("", &["clone", "-q", "--bare", "seed", "origin.git"]);
        world.git("seed", &["remote", "add", "origin", "../origin.git"]);
        world.git("", &["clone", "-q", "origin.git", "work"]);
        world
    }

    fn at(&self, folder: &str) -> PathBuf {
        self.dir.path().join(folder)
    }

    fn runs_git(&self, folder: &str, args: &[&str]) -> Output {
        let date = format!("{COMMITTED_AT} +0000");
        Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(self.at(folder))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date)
            .output()
            .unwrap()
    }

    fn git(&self, folder: &str, args: &[&str]) -> String {
        let ran = self.runs_git(folder, args);
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn commits(&self, folder: &str, file: &str, text: &str) {
        std::fs::write(self.at(folder).join(file), text).unwrap();
        self.git(folder, &["add", "--all"]);
        self.git(folder, &["commit", "-q", "-m", &format!("Say {text}")]);
    }

    fn origin_moves(&self, text: &str) {
        self.commits("seed", "news.txt", text);
        self.git("seed", &["push", "-q", "origin", "main"]);
    }

    fn fetched(&self, git_dir: &str, age: SignedDuration) {
        let since_the_epoch = u64::try_from(after(age).as_second()).unwrap();
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(since_the_epoch);
        std::fs::File::options()
            .append(true)
            .open(self.at(git_dir).join("FETCH_HEAD"))
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    fn start(&self, folder: &str, now: Timestamp, wait: Duration) -> Start {
        Start::new(self.at(folder), ("origin", "main"), now, wait)
    }

    fn told(&self, folder: &str, age: SignedDuration) -> String {
        let start = self.start(folder, after(age), LONG);
        let lines = [DISTANCE, BRANCH, UNCOMMITTED];
        let StartText { text, left_out } = ask(&lines, &start, LONG).text(DEFAULT_START_TEXT_BYTES);
        assert!(left_out.is_empty(), "{left_out:?}");
        assert!(text.len() <= DEFAULT_START_TEXT_BYTES, "{text}");
        text
    }

    fn head(&self, folder: &str) -> String {
        self.git(folder, &["rev-parse", "--short", "HEAD"])
    }
}

fn says(line: &'static str) -> Says {
    Says::OnItsOwnLine(line.to_owned())
}

#[test]
fn a_clean_and_current_checkout_is_told_in_one_line() {
    let world = World::new();
    assert_eq!(
        world.told("work", FOUR_MINUTES),
        format!(
            "Branch main at {} \"Say hello\", committed 4 minutes ago. Nothing uncommitted. Level with origin/main as fetched 4 minutes ago.",
            world.head("work")
        )
    );
}

#[test]
fn a_checkout_with_no_remote_says_so_in_its_one_line() {
    let world = World::new();
    world.git("work", &["remote", "remove", "origin"]);
    let told = world.told("work", FOUR_MINUTES);
    assert!(
        told.ends_with("Nothing uncommitted. No remote origin."),
        "{told}"
    );
    assert_eq!(told.lines().count(), 1, "{told}");
}

#[test]
fn a_detached_head_is_told_as_on_no_branch() {
    let world = World::new();
    world.git("work", &["checkout", "-q", "--detach"]);
    let told = world.told("work", FOUR_MINUTES);
    let head = world.head("work");
    assert!(
        told.starts_with(&format!("Detached HEAD, on no branch, at {head} \"")),
        "{told}"
    );
}

#[test]
fn a_rebase_under_way_names_the_branch_being_rebased() {
    let world = World::new();
    world.git("work", &["checkout", "-q", "-b", "feature"]);
    world.commits("work", "greeting.txt", "good day");
    world.git("work", &["checkout", "-q", "main"]);
    world.commits("work", "greeting.txt", "good evening");
    for backend in ["--merge", "--apply"] {
        let stopped = world.runs_git("work", &["rebase", backend, "main", "feature"]);
        assert!(!stopped.status.success(), "{stopped:?}");
        let told = world.told("work", FOUR_MINUTES);
        let head = world.head("work");
        assert!(
            told.starts_with(&format!(
                "Rebase of feature under way, stopped at {head} \"Say good evening\""
            )),
            "{backend}: {told}"
        );
        assert!(
            told.contains("1 file uncommitted: greeting.txt."),
            "{backend}: {told}"
        );
        world.git("work", &["rebase", "--abort"]);
    }
}

#[test]
fn a_repository_with_no_commit_yet_names_its_branch() {
    let world = World::new();
    world.git("", &["init", "-q", "-b", "trunk", "empty"]);
    assert_eq!(
        world.told("empty", FOUR_MINUTES),
        "Branch trunk, with no commit yet. Nothing uncommitted. No remote origin."
    );
}

#[test]
fn fifty_uncommitted_files_are_a_count_and_a_few_names_within_the_limit() {
    let world = World::new();
    let folder = world.at("work").join("new");
    std::fs::create_dir(&folder).unwrap();
    for number in 10..60 {
        let name = format!("{number}-{}", "long".repeat(40));
        std::fs::write(folder.join(name), "").unwrap();
    }
    let told = world.told("work", FOUR_MINUTES);
    let line = told.lines().nth(1).unwrap();
    assert!(line.starts_with("50 files uncommitted: …"), "{told}");
    assert!(line.ends_with(" and 47 more."), "{told}");
}

#[test]
fn behind_and_ahead_come_with_the_age_of_the_last_fetch() {
    let world = World::new();
    world.origin_moves("one");
    world.origin_moves("two");
    world.git("work", &["fetch", "-q"]);
    world.fetched("work/.git", SignedDuration::ZERO);
    world.commits("work", "own.txt", "mine");
    assert_eq!(
        world.told("work", FOUR_MINUTES).lines().nth(1),
        Some("1 ahead of and 2 behind origin/main as fetched 4 minutes ago.")
    );
    assert_eq!(
        world.told("work", A_WEEK).lines().nth(1),
        Some(
            "1 ahead of and 2 behind origin/main as last fetched 7 days ago: it may have moved since, which git fetch origin would tell."
        )
    );
}

#[test]
fn a_week_after_the_last_fetch_no_line_calls_the_branch_current() {
    let world = World::new();
    let told = world.told("work", A_WEEK);
    assert_eq!(
        told.lines().nth(1),
        Some(
            "No commit apart from origin/main as last fetched 7 days ago: it may have moved since, which git fetch origin would tell."
        ),
    );
    for current in ["Level with", "up to date", "as fetched"] {
        assert!(!told.contains(current), "{told}");
    }
}

#[test]
fn only_a_fetch_that_brought_the_default_branch_makes_its_age_young() {
    let world = World::new();
    world.git("seed", &["push", "-q", "origin", "main:other"]);
    world.git("work", &["fetch", "-q", "origin", "other"]);
    world.fetched("work/.git", A_WEEK);
    assert!(world.told("work", A_WEEK).contains("last fetched 7 days"));

    let gone = world.at("gone.git").display().to_string();
    let failed = world.runs_git("work", &["fetch", "-q", &gone]);
    assert!(!failed.status.success(), "{failed:?}");
    world.fetched("work/.git", A_WEEK);
    assert!(world.told("work", A_WEEK).contains("last fetched 7 days"));

    world.git("work", &["fetch", "-q", "origin", "main"]);
    world.fetched("work/.git", A_WEEK);
    let told = world.told("work", A_WEEK + FOUR_MINUTES);
    assert!(
        told.contains("Level with origin/main as fetched 4 minutes ago."),
        "{told}"
    );
}

#[test]
fn a_fetch_in_the_main_checkout_counts_in_a_linked_work_tree_and_the_other_way_round() {
    let world = World::new();
    world.git("work", &["worktree", "add", "-q", "-b", "side", "../side"]);
    for (fetches, git_dir, reads) in [
        ("work", "work/.git", "side"),
        ("side", "work/.git/worktrees/side", "work"),
    ] {
        world.git(fetches, &["fetch", "-q"]);
        world.fetched(git_dir, A_WEEK);
        let told = world.told(reads, A_WEEK + FOUR_MINUTES);
        assert!(told.contains("as fetched 4 minutes ago."), "{told}");
        std::fs::remove_file(world.at(git_dir).join("FETCH_HEAD")).unwrap();
    }
}

#[test]
fn a_shallow_clone_is_told_no_count() {
    let world = World::new();
    world.origin_moves("one");
    let origin = format!("file://{}", world.at("origin.git").display());
    world.git("", &["clone", "-q", "--depth", "1", &origin, "shallow"]);
    let told = world.told("shallow", FOUR_MINUTES);
    assert!(told.contains("\nThis clone is shallow"), "{told}");
}

#[test]
fn the_git_a_line_runs_reaches_no_remote_not_even_one_on_this_disk() {
    let world = World::new();
    let start = world.start("work", after(FOUR_MINUTES), LONG);
    world.git("work", &["ls-remote", "origin"]);
    for args in [&["ls-remote", "origin"][..], &["fetch", "origin"]] {
        let refused = start.git(args).unwrap_err().to_string();
        assert!(refused.contains("not allowed"), "{refused}");
    }
}

#[test]
fn a_slow_line_is_left_out_and_named_and_the_start_does_not_wait_for_it() {
    assert!(
        LINES_WAIT < Duration::from_secs(1),
        "Keep LINES_WAIT under the second a session's start may wait"
    );
    let world = World::new();
    let quick = StartLine {
        name: "quick",
        rank: 1,
        says: |_| Ok(says("Quick.")),
    };
    let sleeps = StartLine {
        name: "sleeps",
        rank: 3,
        says: |_| {
            std::thread::sleep(NAP);
            Ok(says("Slow."))
        },
    };
    let waits_for_git = StartLine {
        name: "waits-for-git",
        rank: 2,
        says: |start| {
            let nap = format!("alias.nap=!sleep {}", NAP.as_secs());
            start.git(&["-c", &nap, "nap"]).map(Says::OnItsOwnLine)
        },
    };
    let wait = Duration::from_secs(2);
    let start = world.start("work", after(FOUR_MINUTES), wait);
    let began = os::call_began();
    let told = ask(&[quick, sleeps, waits_for_git], &start, wait).text(600);
    assert!(began.elapsed() < NAP, "{:?}", began.elapsed());
    assert_eq!(
        told.text,
        "Quick.\nLeft out: sleeps (slow), waits-for-git (slow)."
    );
}

#[test]
fn a_line_that_fails_or_panics_is_named_and_the_others_are_told() {
    let world = World::new();
    let start = world.start("work", after(FOUR_MINUTES), LONG);
    let fails = StartLine {
        name: "fails",
        rank: 3,
        says: |start| start.git(&["no-such-command"]).map(Says::OnItsOwnLine),
    };
    let panics = StartLine {
        name: "panics",
        rank: 2,
        says: |_| panic!("a line of a factory's own"),
    };
    let nothing = StartLine {
        name: "nothing",
        rank: 1,
        says: |_| Ok(Says::Nothing),
    };
    let told = ask(&[fails, nothing, panics, UNCOMMITTED], &start, LONG).text(600);
    assert_eq!(
        told.text,
        "Nothing uncommitted.\nLeft out: fails (failed), panics (failed)."
    );
    let error = told.left_out[0].error.as_deref().unwrap();
    assert!(error.contains("no-such-command"), "{error}");
}

#[test]
fn a_full_text_leaves_out_the_lowest_ranks_and_names_them() {
    let start = Start::new(
        Path::new("/").to_owned(),
        ("origin", "main"),
        after(FOUR_MINUTES),
        LONG,
    );
    let line = |name, rank, says| StartLine { name, rank, says };
    let lines = [
        line("low", 1, |_| Ok(says("Low, and as long as the rest."))),
        line("high", 9, |_| Ok(says("High,\nand on one line."))),
        line("middle", 5, |_| Ok(says("Middle, which is long too."))),
    ];
    let told = |most| ask(&lines, &start, LONG).text(most);
    assert_eq!(
        told(600).text,
        "High, and on one line.\nMiddle, which is long too.\nLow, and as long as the rest."
    );
    let without_low =
        "High, and on one line.\nMiddle, which is long too.\nLeft out: low (no room).";
    assert_eq!(told(without_low.len()).text, without_low);
    let only_high = "High, and on one line.\nLeft out: low (no room), middle (no room).";
    assert_eq!(told(without_low.len() - 1).text, only_high);
    for most in 0..without_low.len() {
        let told = told(most);
        assert!(told.text.len() <= most, "{told:?}");
        assert!(told.left_out.iter().all(|left| left.why == Why::NoRoom));
    }
}
