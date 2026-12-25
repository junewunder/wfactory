use std::path::{Path, PathBuf};
use std::process::Command;

use clap::Parser;
use jiff::{SignedDuration, Timestamp};
use lane::{Drafts, Repo, VirtualClock};
use machines::unit::{Event, State};
use serde_json::json;
use store::Store;
use test_github::{FakeGh, Place};
use test_services::MadeOnce;
use tracker::{Acting, HandOff, NewsKind, On, Tracker, UnitId};

use crate::cli::Cli;
use crate::commands::{FactoryKnows, execute, open_store};
use crate::output::Output;

const TTL: SignedDuration = SignedDuration::from_mins(5);
const ITS: UnitId = UnitId(1);
const NEEDS_IT: UnitId = UnitId(2);

fn now() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

struct World {
    dir: tempfile::TempDir,
    gh: FakeGh,
}

impl World {
    fn with_a_claimed_unit_and_one_that_needs_it() -> World {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path();
        std::fs::create_dir(at.join("state")).unwrap();
        static CLONED: MadeOnce = MadeOnce::new();
        CLONED
            .put_in(at, |at| {
                git(at, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
                git(at, &["clone", "-q", "origin.git", "repo"]);
                let repo = at.join("repo");
                git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
                git(&repo, &["push", "-q", "origin", "HEAD:main"]);
            })
            .unwrap();
        let gh = FakeGh::new(Place {
            dir: at.to_owned(),
            origin: at.join("origin.git"),
            clock: std::sync::Arc::new(VirtualClock::new(now())),
        });
        let world = World { dir, gh };
        let mut store = world.store();
        let mut tracker = Tracker::new(&mut store);
        for title in ["Fold the map", "Pack the map"] {
            tracker.add(title, "", "unit", now()).unwrap();
        }
        tracker.need(NEEDS_IT, &On::Unit(ITS), now()).unwrap();
        tracker.claim("lane-1", TTL, now()).unwrap().unwrap();
        drop(store);
        world
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn store(&self) -> Store {
        open_store(&self.state(), now()).unwrap()
    }

    fn base(&self) -> String {
        git(&self.repo(), &["rev-parse", "origin/main"])
    }

    fn branch(&self) -> String {
        tracker::branch_of(self.store().sql().unwrap(), ITS).unwrap()
    }

    fn commits(&self) -> String {
        let (repo, branch) = (self.repo(), self.branch());
        git(&repo, &["checkout", "-q", "-b", &branch, "origin/main"]);
        for part in ["one", "two"] {
            std::fs::write(repo.join(part), part).unwrap();
            git(&repo, &["add", part]);
            git(&repo, &["commit", "-q", "-m", part]);
        }
        git(&repo, &["push", "-q", "origin", &branch]);
        git(&repo, &["rev-parse", "HEAD"])
    }

    fn a_person_opens_its_pull_request(&self) -> String {
        let commit = self.commits();
        let branch = self.branch();
        self.gh.run(&[
            "pr", "create", "--head", &branch, "--title", "t", "--body", "b",
        ]);
        commit
    }

    fn opens_its_pull_request(&self) -> String {
        let commit = self.a_person_opens_its_pull_request();
        let writes = rusqlite::Connection::open(self.state().join(crate::DATABASE_FILE)).unwrap();
        writes
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (1, 1, 0, ?1, '{}', 0)",
                [tracker::PULL_REQUEST_STEP],
            )
            .unwrap();
        writes
            .execute(
                "UPDATE effect SET result = ?1, ended_at = 0",
                [json!({"number": 1, "url": "u", "head": commit}).to_string()],
            )
            .unwrap();
        commit
    }

    fn is_stuck(&self) {
        Tracker::new(&mut self.store())
            .escalate(ITS, 1, "the lane failed", now())
            .unwrap();
    }

    fn hands_off_and_is_parked(&self, commit: &str, base: &str) {
        let hand_off = HandOff {
            commit: commit.to_owned(),
            base: base.to_owned(),
            checked: json!({}),
            checks: json!([]),
            scope: None,
        };
        let mut store = self.store();
        let mut tracker = Tracker::new(&mut store);
        tracker.hand_off(ITS, 1, &hand_off, now()).unwrap();
        tracker.park(ITS, "I land it by hand", now()).unwrap();
    }

    fn done(&self, options: &[&str]) -> Result<(), String> {
        let words = ["wf", "tracker", "done", "1", "--note", "merged by hand"];
        let cli = Cli::try_parse_from(words.iter().chain(options)).unwrap();
        let drafts = Drafts {
            gh: self.gh.gh(),
            repo: Repo::new(self.repo()),
            git_limit: lane::DEFAULT_GIT_LIMIT,
        };
        let knows = FactoryKnows {
            drafts: Some(&drafts),
            ..FactoryKnows::default()
        };
        execute(
            &cli.command,
            &self.state(),
            &now,
            0,
            &knows,
            &Acting::new("overseer-2", "merged by hand").unwrap(),
            Output::of(true),
        )
        .map(drop)
        .map_err(|error| format!("{error:#}"))
    }

    fn stands(&self) -> State {
        Tracker::new(&mut self.store()).show(ITS).unwrap().0.state
    }

    fn last_move(&self) -> (Event, String) {
        let (_, moves) = Tracker::new(&mut self.store()).show(ITS).unwrap();
        let last = moves.last().unwrap();
        assert_eq!(last.actor, "overseer-2");
        (last.event, last.note.clone())
    }

    fn landed_commit(&self) -> Option<String> {
        tracker::landed_commit(self.store().sql().unwrap(), ITS).unwrap()
    }

    fn landed_in_the_news(&self) -> Vec<Option<String>> {
        let store = self.store();
        tracker::landed_since(store.sql().unwrap(), now())
            .unwrap()
            .into_iter()
            .map(|landed| landed.commit)
            .collect()
    }

    fn the_other_is_claimed(&self) -> bool {
        let claimed = Tracker::new(&mut self.store())
            .claim("lane-1", TTL, now())
            .unwrap();
        claimed.is_ok_and(|claim| claim.unit.id == NEEDS_IT)
    }
}

#[test]
fn a_stuck_unit_whose_pull_request_was_squashed_is_done_with_that_commit_and_frees_what_needs_it() {
    let world = World::with_a_claimed_unit_and_one_that_needs_it();
    let head = world.opens_its_pull_request();
    world.is_stuck();
    assert!(!world.the_other_is_claimed());
    world.gh.owner_merges(1, "--squash");
    let merged = world.gh.merge_commit(1).trim().to_owned();
    world.done(&[]).unwrap();
    git(&world.repo(), &["fetch", "-q", "origin"]);
    let on_the_branch = git(&world.repo(), &["rev-list", "origin/main"]);
    assert!(on_the_branch.contains(&merged) && !on_the_branch.contains(&head));
    assert_eq!(world.stands(), State::Done);
    assert_eq!(
        world.last_move(),
        (
            Event::Settle,
            format!("landed {merged} by pull request #1: merged by hand")
        )
    );
    assert_eq!(world.landed_commit(), Some(merged.clone()));
    assert_eq!(world.landed_in_the_news(), [Some(merged)]);
    assert!(world.the_other_is_claimed());
}

#[test]
fn a_pull_request_a_person_opened_and_squashed_for_a_unit_stuck_before_its_own_is_proof() {
    let world = World::with_a_claimed_unit_and_one_that_needs_it();
    world.is_stuck();
    world.a_person_opens_its_pull_request();
    world.gh.owner_merges(1, "--squash");
    let merged = world.gh.merge_commit(1).trim().to_owned();
    world.done(&[]).unwrap();
    assert_eq!(world.stands(), State::Done);
    assert_eq!(world.last_move().0, Event::Settle);
    assert_eq!(world.landed_commit(), Some(merged));
    assert!(world.the_other_is_claimed());
}

#[test]
fn a_factory_with_no_github_is_told_it_could_not_be_asked_and_not_that_nothing_was_merged() {
    let world = World::with_a_claimed_unit_and_one_that_needs_it();
    world.is_stuck();
    let why = "none of the git remotes point to a known GitHub host";
    let has_no_github = format!("echo '{why}' >&2\nexit 1");
    world.gh.hook_before("pr-list", &has_no_github);
    let refused = world.done(&[]).unwrap_err();
    for says in ["GitHub could not be asked", why, "--on-my-word"] {
        assert!(refused.contains(says), "{refused}");
    }
    assert!(!refused.contains("found no merged"), "{refused}");
    assert_eq!(world.stands(), State::Stuck);
    world.gh.hook_before("pr-list", &has_no_github);
    world.done(&["--on-my-word"]).unwrap();
    assert_eq!(world.last_move().0, Event::Vouch);
}

#[test]
fn without_proof_a_unit_stays_stuck_and_is_done_only_on_someones_word() {
    let world = World::with_a_claimed_unit_and_one_that_needs_it();
    world.opens_its_pull_request();
    world.is_stuck();
    let refused = world.done(&[]).unwrap_err();
    assert!(refused.contains("--on-my-word"), "{refused}");
    assert_eq!(world.stands(), State::Stuck);
    assert!(!world.the_other_is_claimed());

    world.done(&["--on-my-word"]).unwrap();
    assert_eq!(world.stands(), State::Done);
    let (event, note) = world.last_move();
    assert_eq!(event, Event::Vouch);
    assert!(note.contains("on the word of overseer-2"), "{note}");
    assert!(note.ends_with(": merged by hand"), "{note}");
    assert_eq!(world.landed_commit(), None);
    let store = world.store();
    let sql = store.sql().unwrap();
    let start = tracker::Cursor::before(sql, now()).unwrap();
    let news = tracker::news(sql, start, now(), tracker::USAGE_LIMIT_ENDED).unwrap();
    assert!(
        news.items
            .iter()
            .any(|item| item.kind == NewsKind::Finished && format!("{item:?}").contains(&note)),
        "{news:?}"
    );
    drop(store);
    assert!(world.the_other_is_claimed());
}

#[test]
fn proof_is_recorded_also_when_a_word_is_given() {
    let world = World::with_a_claimed_unit_and_one_that_needs_it();
    world.opens_its_pull_request();
    world.is_stuck();
    world.gh.owner_merges(1, "--squash");
    world.done(&["--on-my-word"]).unwrap();
    assert_eq!(world.last_move().0, Event::Settle);
    assert!(world.landed_commit().is_some());
}

#[test]
fn a_claimed_unit_is_refused_whatever_landed_and_github_is_not_asked() {
    let world = World::with_a_claimed_unit_and_one_that_needs_it();
    world.opens_its_pull_request();
    world.gh.owner_merges(1, "--squash");
    let asked = world.gh.calls().len();
    for options in [&[][..], &["--on-my-word"]] {
        let refused = world.done(options).unwrap_err();
        assert!(refused.contains("only a stuck or parked unit"), "{refused}");
    }
    assert_eq!(world.gh.calls().len(), asked);
    assert_eq!(world.stands(), State::Claimed);
}

#[test]
fn a_parked_units_last_candidate_on_the_branch_is_proof() {
    let world = World::with_a_claimed_unit_and_one_that_needs_it();
    let base = world.base();
    let commit = world.commits();
    world.hands_off_and_is_parked(&commit, &base);
    assert!(world.done(&[]).is_err());
    assert_eq!(world.stands(), State::Parked);
    let to_main = format!("{commit}:main");
    git(&world.repo(), &["push", "-q", "origin", &to_main]);
    world.done(&[]).unwrap();
    assert_eq!(world.landed_commit(), Some(commit.clone()));
    assert_eq!(world.landed_in_the_news(), [Some(commit.clone())]);
    let mut store = world.store();
    let candidates = Tracker::new(&mut store).candidates(ITS).unwrap();
    assert_eq!(candidates[0].landed, Some(commit.clone()));
    let landings = tracker::landings(store.sql().unwrap()).unwrap();
    assert_eq!(landings.len(), 1);
    assert_eq!(landings[0].onto, Some(base));
    drop(store);
    assert!(world.the_other_is_claimed());
}

#[test]
fn a_candidate_that_added_nothing_to_the_branch_is_no_proof() {
    let world = World::with_a_claimed_unit_and_one_that_needs_it();
    let base = world.base();
    world.hands_off_and_is_parked(&base, &base);
    assert!(world.done(&[]).is_err());
    assert_eq!(world.stands(), State::Parked);
}
