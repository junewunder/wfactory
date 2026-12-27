use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use jiff::{SignedDuration, Timestamp};
use os::Disk;
use rusqlite::Connection;
use store::Store;
use test_services::{MadeOnce, Scripted};
use tracker::{Tracker, UnitId};

use super::{ABOUT_FILE, About, BUNDLE_FILE, Backup, Made, MadeBy, about, partial_name};
use crate::commands::{DATABASE_FILE, open_store};
use crate::logging::LOG_FILE;
use crate::output::Render;

const PLENTY: Disk = Disk {
    free: 1 << 40,
    total: 1 << 41,
};

struct World {
    dir: tempfile::TempDir,
    os: Scripted,
}

struct StopsWhenDropped<'a>(&'a AtomicBool);

impl Drop for StopsWhenDropped<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn hour(n: i64) -> Timestamp {
    Timestamp::UNIX_EPOCH + SignedDuration::from_hours(n)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let ran = Command::new("git")
        .args([
            "-c",
            "user.name=wf",
            "-c",
            "user.email=wf@localhost",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

fn units_in(database: &Path) -> i64 {
    Connection::open(database)
        .unwrap()
        .query_row("SELECT count(*) FROM unit", [], |row| row.get(0))
        .unwrap()
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
            os: Scripted::new(),
        };
        world.os.set_disk(Ok(PLENTY));
        for made in [world.root(), world.state(), world.backups()] {
            std::fs::create_dir(made).unwrap();
        }
        static BEGUN: MadeOnce = MadeOnce::new();
        BEGUN
            .put_in(&world.root(), |root| {
                git(root, &["init", "-q", "-b", "main"]);
                git(root, &["commit", "-q", "--allow-empty", "-m", "Begin"]);
            })
            .unwrap();
        drop(world.store());
        let log = Connection::open(world.state().join(LOG_FILE)).unwrap();
        log.execute_batch("CREATE TABLE event (id INTEGER); INSERT INTO event VALUES (7);")
            .unwrap();
        world
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("checkout")
    }

    fn state(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn backups(&self) -> PathBuf {
        self.dir.path().join("backups")
    }

    fn store(&self) -> Store {
        open_store(&self.state(), hour(0)).unwrap()
    }

    fn commit_on(&self, name: &str) -> String {
        let root = self.root();
        let tree = git(&root, &["write-tree"]);
        let commit = git(&root, &["commit-tree", &tree, "-p", "main", "-m", name]);
        git(&root, &["update-ref", name, &commit]);
        commit
    }

    fn with<T>(&self, into: &Path, work: impl FnOnce(&Backup<'_>) -> T) -> T {
        work(&Backup {
            factory: "toy factory",
            os: &self.os,
            state_dir: &self.state(),
            root: &self.root(),
            into,
        })
    }

    fn makes(&self, at: Timestamp) -> anyhow::Result<Made> {
        self.with(&self.backups(), |backup| backup.make(at))
    }

    fn makes_and_keeps(&self, keep: u32, at: Timestamp) -> anyhow::Result<Made> {
        self.with(&self.backups(), |backup| backup.make_and_keep(keep, at))
    }
}

fn claimed(store: &mut Store, title: &str) -> (UnitId, u32, String) {
    let mut tracker = Tracker::new(store);
    tracker.add(title, "", "unit", hour(0)).unwrap();
    let claim = tracker
        .claim("lane-1", SignedDuration::from_mins(30), hour(0))
        .unwrap()
        .unwrap();
    let branch = branch_of(store, claim.unit.id);
    (claim.unit.id, claim.attempt, branch)
}

fn branch_of(store: &Store, id: UnitId) -> String {
    let branch = tracker::branch_of(store.sql().unwrap(), id).unwrap();
    format!("refs/heads/{branch}")
}

#[test]
fn a_copy_made_while_units_are_added_is_sound_and_holds_every_unit_added_before() {
    let world = World::new();
    let mut store = world.store();
    let mut tracker = Tracker::new(&mut store).with_queue_cap(u32::MAX);
    for n in 0..20 {
        tracker
            .add(&format!("before {n}"), "", "unit", hour(0))
            .unwrap();
    }
    let by_file = world.dir.path().join("by-file.db");
    std::fs::copy(world.state().join(DATABASE_FILE), &by_file).unwrap();
    let by_file = Connection::open(by_file)
        .unwrap()
        .query_row("SELECT count(*) FROM unit", [], |row| row.get::<_, i64>(0))
        .unwrap_or(0);
    assert!(
        by_file < 20,
        "a copy by file misses the write-ahead file, and it held {by_file}"
    );

    let (stop, began) = (AtomicBool::new(false), AtomicBool::new(false));
    let made = std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut store = world.store();
            let mut tracker = Tracker::new(&mut store).with_queue_cap(u32::MAX);
            while !stop.load(Ordering::Relaxed) {
                tracker.add("during", "", "unit", hour(0)).unwrap();
                began.store(true, Ordering::Relaxed);
            }
        });
        scope.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                for name in names_in(&world.backups()) {
                    if !name.starts_with('.') {
                        let holds = names_in(&world.backups().join(name));
                        assert_eq!(holds, [ABOUT_FILE, LOG_FILE, DATABASE_FILE]);
                    }
                }
                std::thread::yield_now();
            }
        });
        let _ends_both = StopsWhenDropped(&stop);
        test_services::until("the writer adds its first unit", || {
            began.load(Ordering::Relaxed)
        });
        world.makes(hour(1))
    })
    .unwrap();

    assert_eq!(
        names_in(&world.backups()),
        ["toy-factory-1970-01-01T010000.000Z"]
    );
    let copy = Connection::open(made.path.join(DATABASE_FILE)).unwrap();
    let sound: String = copy
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(sound, "ok");
    let before: i64 = copy
        .query_row(
            "SELECT count(*) FROM unit WHERE title LIKE 'before %'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(before, 20);
    let logged: i64 = Connection::open(made.path.join(LOG_FILE))
        .unwrap()
        .query_row("SELECT id FROM event", [], |row| row.get(0))
        .unwrap();
    assert_eq!(logged, 7);
    assert_eq!(
        about(&made.path).unwrap(),
        About {
            factory: String::from("toy factory"),
            store: store.id().to_string(),
            schema: store::SCHEMA_VERSION,
            wf_revision: store::wfactory_rev().to_owned(),
            made_at: hour(1),
            made_by: MadeBy::Command,
            folders: Some(super::Folders::of(&world.root(), &world.state()).unwrap()),
            refs: super::Refs::new(),
        }
    );
    let said = made.human();
    assert!(
        said.contains("left out: work trees") && said.contains("job output"),
        "{said}"
    );
}

#[test]
fn the_bundle_holds_a_stuck_units_commit_and_wfs_refs_but_no_landed_work_or_other_branch() {
    let world = World::new();
    let mut store = world.store();
    let (stuck, attempt, stuck_branch) = claimed(&mut store, "stuck");
    let mut tracker = Tracker::new(&mut store);
    tracker.escalate(stuck, attempt, "", hour(0)).unwrap();
    let (landed, attempt, landed_branch) = claimed(&mut store, "landed");
    let change = store.change().unwrap();
    change
        .sql()
        .execute(
            "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
             VALUES (?1, ?2, 0, 'push', '{\"commit\":\"abc\"}', 0)",
            [landed.0, i64::from(attempt)],
        )
        .unwrap();
    change
        .sql()
        .execute(
            "UPDATE effect SET result = '{\"push\":\"landed\"}', ended_at = 1",
            [],
        )
        .unwrap();
    change.commit().unwrap();
    let mut tracker = Tracker::new(&mut store);
    tracker.finish(landed, attempt, "", hour(0)).unwrap();
    let (kept, attempt, kept_branch) = claimed(&mut store, "done and nowhere else");
    let mut tracker = Tracker::new(&mut store);
    tracker.finish(kept, attempt, "", hour(0)).unwrap();
    let start = format!("refs/wf/start/t{stuck}");
    for name in [&stuck_branch, &kept_branch, &start] {
        world.commit_on(name);
    }
    let of_nobody = format!("refs/heads/{}of-nobody", tracker::BRANCH_PREFIX);
    for left_out in [&landed_branch, &of_nobody] {
        world.commit_on(left_out);
    }

    let made = world.makes(hour(1)).unwrap();
    let mut held = vec![stuck_branch, kept_branch, start];
    held.sort();
    assert_eq!(
        made.backup.refs.keys().collect::<Vec<_>>(),
        Vec::from_iter(&held)
    );

    let elsewhere = world.dir.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    git(&elsewhere, &["init", "-q", "--bare"]);
    let bundle = made.path.join(BUNDLE_FILE);
    let bundle = bundle.to_str().unwrap();
    git(&elsewhere, &["bundle", "verify", bundle]);
    git(&elsewhere, &["fetch", "-q", bundle, "refs/*:refs/*"]);
    for (name, commit) in &made.backup.refs {
        assert_eq!(&git(&elsewhere, &["rev-parse", name]), commit);
        assert_eq!(
            commit,
            &git(&world.root(), &["rev-parse", name]),
            "{name} is where the checkout has it"
        );
    }
    git(&elsewhere, &["fsck", "--full", "--strict"]);
}

#[test]
fn a_backup_that_stops_halfway_leaves_no_folder_and_the_older_ones_stay() {
    let world = World::new();
    let first = world.makes_and_keeps(1, hour(1)).unwrap();
    let log = world.state().join(LOG_FILE);
    let whole = std::fs::read(&log).unwrap();
    std::fs::write(&log, "no database, as on a broken disk").unwrap();
    let failed = format!("{:#}", world.makes_and_keeps(1, hour(2)).unwrap_err());
    assert!(failed.contains("cannot copy the log"), "{failed}");
    let first_name = first.path.file_name().unwrap().to_str().unwrap();
    assert_eq!(names_in(&world.backups()), [first_name]);

    std::fs::write(&log, whole).unwrap();
    let killed = world.backups().join(partial_name(&first.backup.store));
    std::fs::create_dir(&killed).unwrap();
    std::fs::write(killed.join(DATABASE_FILE), "half of a sta").unwrap();
    let next = world.makes_and_keeps(1, hour(3)).unwrap();
    let next_name = next.path.file_name().unwrap().to_str().unwrap();
    assert_eq!(names_in(&world.backups()), [next_name]);
}

#[test]
fn only_the_oldest_of_this_factorys_own_scheduled_backups_go() {
    let world = World::new();
    let by_hand = world.makes(hour(1)).unwrap().path;
    let another = world.backups().join("another");
    std::fs::create_dir(&another).unwrap();
    let theirs = About {
        store: String::from("another"),
        made_by: MadeBy::Schedule,
        ..about(&by_hand).unwrap()
    };
    std::fs::write(
        another.join(ABOUT_FILE),
        serde_json::to_string(&theirs).unwrap(),
    )
    .unwrap();
    let made: Vec<PathBuf> = (2..6)
        .map(|n| world.makes_and_keeps(2, hour(n)).unwrap().path)
        .collect();
    let there: Vec<bool> = made.iter().map(|path| path.exists()).collect();
    assert_eq!(there, [false, false, true, true]);
    assert!(by_hand.exists() && another.exists());

    let clock_went_back = world.makes_and_keeps(1, hour(0)).unwrap().path;
    assert!(clock_went_back.exists(), "the one just made always stays");
    assert_eq!(names_in(&world.backups()).len(), 3);
}

#[test]
fn too_little_space_is_refused_with_the_size_needed_before_anything_is_written() {
    let world = World::new();
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.resize(4 * 1024 * 1024, 0);
    lane::keep_picture(&world.state(), &bytes).unwrap();
    world.os.set_disk(Ok(Disk {
        free: 10,
        total: 1 << 40,
    }));
    let new = world.backups().join("new");
    let refused = world
        .with(&new, |backup| backup.make(hour(1)))
        .unwrap_err()
        .to_string();
    let needed: u64 = refused
        .split_once('(')
        .and_then(|(_, after)| after.split_once(" bytes)"))
        .unwrap()
        .0
        .parse()
        .unwrap();
    assert!(!new.exists());
    let free = |free| {
        world.os.set_disk(Ok(Disk {
            free,
            total: 1 << 40,
        }));
        world.with(&new, |backup| backup.make(hour(1)))
    };
    assert!(free(needed - 1).is_err());
    let made = free(needed).unwrap();
    assert!(
        made.bytes > bytes.len() as u64,
        "count the pictures in the backup size"
    );
    assert!(made.bytes <= needed, "{} of {needed}", made.bytes);

    let unmounted = world.dir.path().join("no-disk/backups");
    let refused = world
        .with(&unmounted, |backup| backup.make(hour(2)))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("not mounted"), "{refused}");
}

#[test]
fn a_state_of_an_older_schema_is_copied_as_it_is_and_not_moved() {
    let world = World::new();
    let mut store = world.store();
    let (_, _, branch) = claimed(&mut store, "open");
    drop(store);
    world.commit_on(&branch);
    let state = world.state().join(DATABASE_FILE);
    store::rewrite_as_of(&state, "run_stack_lander").unwrap();
    let older = store::identify(&state).unwrap();
    assert!(older.schema < store::SCHEMA_VERSION);
    let made = world.makes(hour(1)).unwrap();
    assert_eq!(made.backup.schema, older.schema);
    assert_eq!(store::identify(&state).unwrap(), older);
    assert_eq!(
        store::identify(&made.path.join(DATABASE_FILE)).unwrap(),
        older
    );
    assert_eq!(units_in(&made.path.join(DATABASE_FILE)), 1);
    assert_eq!(made.backup.refs.keys().collect::<Vec<_>>(), [&branch]);
    assert_eq!(
        names_in(&made.path),
        [ABOUT_FILE, BUNDLE_FILE, LOG_FILE, DATABASE_FILE]
    );
}

#[test]
fn two_backups_of_one_factory_never_run_at_once() {
    let world = World::new();
    let refused = world.with(&world.backups(), |backup| {
        let _held = backup.lock().unwrap();
        backup.make(hour(1)).unwrap_err().to_string()
    });
    assert!(refused.contains("another backup"), "{refused}");
    assert_eq!(names_in(&world.backups()), Vec::<String>::new());
}
