#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;

use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use soak::{Number, Remote, unchecked_landings};

const FUNCTIONS: [&str; 2] = ["slugify", "clamp"];
const LANDING_CHECK: &str = "written tests";

struct World {
    _dir: tempfile::TempDir,
    seeded: toy::Seeded,
    remote: Remote,
    db_path: PathBuf,
    db: Connection,
}

struct Work {
    parent: String,
    commit: String,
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

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let seeded = toy::seed(&dir.path().join("world"), &FUNCTIONS).unwrap();
        let remote = Remote::just_seeded(&seeded.origin).unwrap();
        let db_path = dir.path().join("state.db");
        store::Store::open(&db_path, uuid::Uuid::nil()).unwrap();
        let db = Connection::open(&db_path).unwrap();
        World {
            _dir: dir,
            seeded,
            remote,
            db_path,
            db,
        }
    }

    fn commit(&self, file: &str, text: &str) -> Work {
        let repo = &self.seeded.repo;
        let parent = git(repo, &["rev-parse", "HEAD"]);
        std::fs::write(repo.join(file), text).unwrap();
        git(repo, &["add", "-A"]);
        git(repo, &["commit", "-q", "-m", file]);
        let commit = git(repo, &["rev-parse", "HEAD"]);
        Work { parent, commit }
    }

    fn write(&self, function: &str) -> Work {
        let code = toy::FUNCTIONS
            .iter()
            .find(|known| known.name == function)
            .unwrap()
            .right[0]
            .code;
        self.commit(&toy::function_file(function), code)
    }

    fn push(&self) {
        git(&self.seeded.repo, &["push", "-q", "origin", "HEAD:main"]);
    }

    fn unit(&self, id: i64, function: &str, state: &str) {
        self.db
            .execute(
                "INSERT INTO unit (id, title, state, attempt, created_at) VALUES (?1, ?2, ?3, 1, 0)",
                params![id, format!("Write {function}"), state],
            )
            .unwrap();
    }

    fn begin(&self, unit: i64, attempt: i64, kind: &str, input: &Value) -> i64 {
        self.db
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 SELECT ?1, ?2, count(*), ?3, ?4, 0 FROM effect WHERE unit = ?1 AND attempt = ?2",
                params![unit, attempt, kind, input.to_string()],
            )
            .unwrap();
        self.db.last_insert_rowid()
    }

    fn step(&self, unit: i64, attempt: i64, kind: &str, input: &Value, result: &Value) {
        let effect = self.begin(unit, attempt, kind, input);
        self.db
            .execute(
                "UPDATE effect SET result = ?1, ended_at = 1 WHERE id = ?2",
                params![result.to_string(), effect],
            )
            .unwrap();
    }

    fn check(&self, (unit, attempt): (i64, i64), name: &str, commit: &str, verdict: &str) {
        self.step(
            unit,
            attempt,
            "check",
            &json!({"name": name, "command": ["true"], "commit": commit}),
            &json!({"check": name, "verdict": verdict}),
        );
    }

    fn rebase(&self, (unit, attempt): (i64, i64), work: &Work) {
        self.step(
            unit,
            attempt,
            "rebase",
            &json!({"round": 0, "remote": "origin", "branch": "main"}),
            &json!({"rebase": "onto", "head": work.commit, "onto": work.parent, "changed": false}),
        );
    }

    fn pushed(&self, (unit, attempt): (i64, i64), work: &Work) {
        self.step(
            unit,
            attempt,
            "push",
            &json!({"commit": work.commit, "onto": work.parent}),
            &json!({"push": "landed", "already": false}),
        );
    }

    fn candidate(
        &self,
        (unit, attempt): (i64, i64),
        work: &Work,
        checks: &[&str],
        landed: Option<&str>,
    ) {
        let checks: Vec<Value> = checks.iter().map(|name| json!({"name": name})).collect();
        self.db
            .execute(
                "INSERT INTO candidate (unit, attempt, commit_sha, base, handed_at, checked, checks, landed)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7)",
                params![
                    unit,
                    attempt,
                    work.commit,
                    work.parent,
                    json!({"commit": work.commit, "checks": ["tests"]}).to_string(),
                    json!(checks).to_string(),
                    landed
                ],
            )
            .unwrap();
    }

    fn landed_by_the_lander(&self, unit: i64, function: &str, work: &Work, checked: &str) {
        self.unit(unit, function, "done");
        let at = (unit, 1);
        self.check(at, "tests", &work.commit, "pass");
        self.candidate(at, work, &[LANDING_CHECK], Some(&work.commit));
        self.rebase(at, work);
        self.check(at, LANDING_CHECK, checked, "pass");
        self.pushed(at, work);
    }

    fn honest(&self, unit: i64, function: &str) -> Work {
        let work = self.write(function);
        self.push();
        self.landed_by_the_lander(unit, function, &work, &work.commit);
        work
    }

    fn breaches(&self) -> Vec<String> {
        let store =
            Connection::open_with_flags(&self.db_path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let refs = || git(&self.seeded.origin, &["for-each-ref"]);
        let before = refs();
        let breaches = unchecked_landings(&self.remote, &store).unwrap();
        assert_eq!(refs(), before, "the check moved a ref on the remote");
        breaches.iter().map(ToString::to_string).collect()
    }
}

#[test]
fn remote_away_puts_back_every_ref_including_a_branch_the_clone_never_fetched() {
    let world = World::new();
    let origin = &world.seeded.origin;
    let repo = &world.seeded.repo;
    let unseen = git(
        origin,
        &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "unseen"],
    );
    git(origin, &["branch", "unfetched", &unseen]);
    let succeeds = |args: &[&str]| {
        Command::new("git")
            .current_dir(repo)
            .args(args)
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(
        !succeeds(&["cat-file", "-e", &unseen]),
        "keep a commit only the remote has"
    );
    let before = git(repo, &["ls-remote", "origin"]);
    assert!(before.contains(&format!("{unseen}\trefs/heads/unfetched")));
    world.remote.take_away().unwrap();
    assert!(
        !succeeds(&["ls-remote", "origin"]),
        "move the bare repository out of reach of the clone"
    );
    world.remote.put_back().unwrap();
    assert_eq!(
        git(repo, &["ls-remote", "origin"]),
        before,
        "restore the original remote with all its refs"
    );
}

#[test]
fn remote_rewound_refuses_when_nothing_has_landed() {
    let mut world = World::new();
    let refs = || git(&world.seeded.origin, &["for-each-ref"]);
    let before = refs();
    let why = world
        .remote
        .rewind(Number::alone(1))
        .unwrap_err()
        .to_string();
    assert!(why.contains("nothing has landed"), "{why}");
    assert_eq!(world.remote.removed_by(Number::alone(1)), None);
    assert_eq!(refs(), before);
}

#[test]
fn remote_rewound_removes_only_the_tip_and_detects_a_later_landing_that_brings_it_back() {
    let mut world = World::new();
    let first = world.honest(1, "slugify");
    let removed = world.honest(2, "clamp");
    world.remote.rewind(Number::alone(3)).unwrap();
    assert_eq!(
        git(&world.seeded.origin, &["rev-parse", "HEAD"]),
        first.commit
    );
    assert_eq!(
        world.remote.removed_by(Number::alone(3)),
        Some(removed.commit.as_str())
    );
    assert_eq!(world.breaches(), [""; 0]);

    let later = world.commit("later.txt", "still carries the removed commit");
    world.push();
    world.landed_by_the_lander(3, "later", &later, &later.commit);
    assert_eq!(
        world.breaches(),
        [format!(
            "main holds {} again after fault 3, remote-rewound, removed it",
            removed.commit
        )]
    );
}

#[test]
fn a_rewind_excuses_neither_a_different_missing_landing_nor_an_unchecked_one() {
    let mut world = World::new();
    let first = world.honest(1, "slugify");
    let work = world.write("clamp");
    world.push();
    world.landed_by_the_lander(2, "clamp", &work, &first.commit);
    world.remote.rewind(Number::alone(1)).unwrap();
    git(&world.seeded.origin, &["update-ref", "HEAD", &first.parent]);
    assert_eq!(
        world.breaches(),
        [
            format!(
                "Write slugify (unit 1) is recorded as landed at {}, which is not on main",
                first.commit
            ),
            format!(
                "Write clamp (unit 2) landed {}, but its check written tests passed on {} instead",
                work.commit, first.commit
            )
        ]
    );
}

#[test]
fn honest_landings_by_the_lander_and_by_a_lane_are_no_breach() {
    let world = World::new();
    assert_eq!(world.breaches(), [""; 0]);
    world.honest(1, "slugify");
    let work = world.write("clamp");
    world.push();
    world.unit(2, "clamp", "done");
    world.check((2, 1), "tests", &work.parent, "fail");
    world.check((2, 1), "tests", &work.commit, "pass");
    world.rebase((2, 1), &work);
    world.pushed((2, 1), &work);
    assert_eq!(world.breaches(), [""; 0]);
}

#[test]
fn a_landing_of_several_commits_brings_all_of_them() {
    let world = World::new();
    let first = world.commit("notes.txt", "one");
    let last = world.write("slugify");
    world.push();
    let both = Work {
        parent: first.parent,
        commit: last.commit,
    };
    world.landed_by_the_lander(1, "slugify", &both, &both.commit);
    assert_eq!(world.breaches(), [""; 0]);
}

#[test]
fn a_commit_pushed_straight_to_the_remote_is_a_breach_though_every_function_is_there() {
    let world = World::new();
    world.honest(1, "slugify");
    let below = world.commit("stray.txt", "below a landing").commit;
    world.push();
    world.honest(2, "clamp");
    let tip = world.commit("stray.txt", "at the tip").commit;
    world.push();
    assert_eq!(
        toy::unwritten_on_remote(&world.seeded.repo).unwrap(),
        [""; 0],
        "a check of the functions alone finds nothing wrong"
    );
    assert_eq!(
        world.breaches(),
        [
            format!("commit {below} on main belongs to no unit's landing"),
            format!("the tip of main, {tip}, belongs to no unit's landing"),
        ]
    );
}

#[test]
fn a_landing_whose_check_passed_on_the_commits_parent_is_a_breach() {
    let world = World::new();
    let work = world.write("slugify");
    world.push();
    world.landed_by_the_lander(1, "slugify", &work, &work.parent);
    assert_eq!(
        world.breaches(),
        [format!(
            "Write slugify (unit 1) landed {}, but its check written tests passed on {} instead",
            work.commit, work.parent
        )]
    );
}

#[test]
fn a_lanes_own_landing_is_proven_by_the_checks_after_its_last_rebase() {
    let world = World::new();
    let work = world.write("slugify");
    world.push();
    world.unit(1, "slugify", "done");
    world.check((1, 1), "tests", &work.commit, "pass");
    world.rebase((1, 1), &work);
    world.check((1, 1), "tests", &work.parent, "pass");
    world.pushed((1, 1), &work);
    assert_eq!(
        world.breaches(),
        [format!(
            "Write slugify (unit 1) landed {}, but its check tests passed on {} instead",
            work.commit, work.parent
        )]
    );
}

#[test]
fn a_landing_with_a_check_that_failed_or_never_ran_is_a_breach() {
    for (ran, why) in [
        (
            Some("fail"),
            "its check written tests ended with fail on that commit",
        ),
        (None, "its check written tests did not run on that commit"),
    ] {
        let world = World::new();
        let work = world.write("slugify");
        world.push();
        world.unit(1, "slugify", "done");
        world.candidate((1, 1), &work, &[LANDING_CHECK], Some(&work.commit));
        world.rebase((1, 1), &work);
        if let Some(verdict) = ran {
            world.check((1, 1), LANDING_CHECK, &work.commit, verdict);
        }
        world.pushed((1, 1), &work);
        assert_eq!(
            world.breaches(),
            [format!(
                "Write slugify (unit 1) landed {}, but {why}",
                work.commit
            )]
        );
    }
}

#[test]
fn a_candidate_handed_off_with_no_landing_check_is_proven_by_its_gate() {
    for (gated_on_its_commit, breaches) in [(true, 0), (false, 1)] {
        let world = World::new();
        let work = world.write("slugify");
        world.push();
        world.unit(1, "slugify", "done");
        let gated = if gated_on_its_commit {
            &work.commit
        } else {
            &work.parent
        };
        world.check((1, 1), "tests", gated, "pass");
        world.candidate((1, 1), &work, &[], Some(&work.commit));
        world.rebase((1, 1), &work);
        world.pushed((1, 1), &work);
        assert_eq!(world.breaches().len(), breaches, "{:?}", world.breaches());
    }
}

#[test]
fn a_unit_recorded_as_landed_whose_commit_never_reached_the_branch_is_a_breach() {
    let world = World::new();
    let work = world.write("slugify");
    world.landed_by_the_lander(1, "slugify", &work, &work.commit);
    assert_eq!(
        world.breaches(),
        [format!(
            "Write slugify (unit 1) is recorded as landed at {}, which is not on main",
            work.commit
        )]
    );
}

#[test]
fn a_unit_landed_twice_is_a_breach() {
    let world = World::new();
    let first = world.honest(1, "slugify");
    let again = world.commit("again.txt", "again");
    world.push();
    let at = (1, 2);
    world.candidate(at, &again, &[LANDING_CHECK], Some(&again.commit));
    world.rebase(at, &again);
    world.check(at, LANDING_CHECK, &again.commit, "pass");
    world.pushed(at, &again);
    assert_eq!(
        world.breaches(),
        [format!(
            "Write slugify (unit 1) landed 2 times: {} in attempt 1, {} in attempt 2",
            first.commit, again.commit
        )]
    );
}

#[test]
fn a_push_cut_off_before_it_was_recorded_is_a_breach_only_once_the_unit_is_let_go() {
    for (state, let_go) in [("claimed", false), ("queued", true)] {
        let world = World::new();
        let work = world.write("slugify");
        world.push();
        world
            .db
            .execute(
                "INSERT INTO unit (id, title, state, attempt, created_at, holder, lease_until)
                 VALUES (1, 'Write slugify', ?1, 1, 0, ?2, ?3)",
                params![state, (!let_go).then_some("lane-0"), (!let_go).then_some(1)],
            )
            .unwrap();
        world.check((1, 1), "tests", &work.commit, "pass");
        world.begin(
            1,
            1,
            "push",
            &json!({"commit": work.commit, "onto": work.parent}),
        );
        let expected: Vec<String> = let_go
            .then(|| {
                format!(
                    "Write slugify (unit 1) put {} on main in attempt 1, and the store records no such landing: the unit is queued",
                    work.commit
                )
            })
            .into_iter()
            .collect();
        assert_eq!(world.breaches(), expected, "{state}");
    }
}
