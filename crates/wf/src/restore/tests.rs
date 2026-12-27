use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use jiff::{SignedDuration, Timestamp};
use jobs::Jobs;
use machines::Machine;
use machines::unit::State;
use os::{Disk, Observed, Os, TimedCommand};
use rusqlite::Connection;
use serde_json::json;
use store::Store;
use test_services::{MadeOnce, Scripted};
use tracker::{Acting, HandOff, LanderTakes, OWNER_ACTOR, PlannedCommands, Runs, Tracker, UnitId};

use super::{Restore, Restored};
use crate::backup::{ABOUT_FILE, Backup};
use crate::commands::{DATABASE_FILE, open_store};
use crate::logging::{IGNORE_FILE, LOG_FILE};
use crate::output::Render;

const HALF_AN_HOUR: SignedDuration = SignedDuration::from_mins(30);

fn hour(n: i64) -> Timestamp {
    Timestamp::UNIX_EPOCH + SignedDuration::from_hours(n)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let ran = Command::new("git")
        .args(["-c", "user.name=wf", "-c", "user.email=wf@localhost"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

fn commit_on(root: &Path, name: &str, parent: &str) -> String {
    let tree = git(root, &["write-tree"]);
    let commit = git(root, &["commit-tree", &tree, "-p", parent, "-m", name]);
    git(root, &["update-ref", name, &commit]);
    commit
}

fn branch_of(store: &Store, id: UnitId) -> String {
    let branch = tracker::branch_of(store.sql().unwrap(), id).unwrap();
    format!("refs/heads/{branch}")
}

fn every_text_in(database: &Path) -> String {
    let conn = Connection::open(database).unwrap();
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_schema WHERE type = 'table'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut all = String::new();
    for table in tables {
        let mut rows = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
        let columns = rows.column_count();
        let mut rows = rows.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            for at in 0..columns {
                if let rusqlite::types::ValueRef::Text(text) = row.get_ref(at).unwrap() {
                    all.push_str(&format!("{table}: {}\n", String::from_utf8_lossy(text)));
                }
            }
        }
    }
    all
}

struct Place {
    root: PathBuf,
}

impl Place {
    fn new(root: PathBuf) -> Place {
        std::fs::create_dir_all(&root).unwrap();
        static BEGUN: MadeOnce = MadeOnce::new();
        BEGUN
            .put_in(&root, |root| {
                git(root, &["init", "-q", "-b", "main"]);
                git(root, &["commit", "-q", "--allow-empty", "-m", "Begin"]);
            })
            .unwrap();
        Place { root }
    }

    fn state(&self) -> PathBuf {
        self.root.join(".wf")
    }

    fn database(&self) -> PathBuf {
        self.state().join(DATABASE_FILE)
    }

    fn store(&self) -> Store {
        std::fs::create_dir_all(self.state()).unwrap();
        let log = Connection::open(self.state().join(LOG_FILE)).unwrap();
        log.execute_batch("CREATE TABLE IF NOT EXISTS event (id INTEGER)")
            .unwrap();
        open_store(&self.state(), hour(0)).unwrap()
    }
}

struct World {
    dir: tempfile::TempDir,
    os: Scripted,
    old: Place,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let os = Scripted::new();
        os.set_disk(Ok(Disk {
            free: 1 << 40,
            total: 1 << 41,
        }));
        let old = Place::new(dir.path().join("old/toy"));
        drop(old.store());
        World { dir, os, old }
    }

    fn another(&self) -> Place {
        Place::new(self.dir.path().join("elsewhere/renamed"))
    }

    fn backs_up(&self, at: Timestamp) -> PathBuf {
        Backup {
            factory: "toy",
            os: &self.os,
            state_dir: &self.old.state(),
            root: &self.old.root,
            into: &self.dir.path().join("backups"),
        }
        .make(at)
        .unwrap()
        .path
    }

    fn restores(
        &self,
        backup: &Path,
        to: &Place,
        (replace, moved): (bool, bool),
        now: Timestamp,
    ) -> anyhow::Result<Restored> {
        let restore = Restore {
            factory: "toy",
            os: &self.os,
            backup,
            state_dir: &to.state(),
            root: &to.root,
            replace,
            moved,
        };
        let prepared = restore.prepare(now)?;
        let settled = restore.settle(&prepared, now)?;
        restore.place(prepared, settled)
    }

    fn refused(&self, backup: &Path, to: &Place, replace: bool) -> String {
        let refused = self.restores(backup, to, (replace, false), hour(9));
        format!("{:#}", refused.unwrap_err())
    }
}

fn claims(store: &mut Store, title: &str) -> UnitId {
    let mut tracker = Tracker::new(store);
    tracker.add(title, "", "unit", hour(0)).unwrap();
    let claim = tracker
        .claim("lane-1", HALF_AN_HOUR, hour(0))
        .unwrap()
        .unwrap();
    claim.unit.id
}

fn lands(store: &mut Store, title: &str) -> UnitId {
    let id = claims(store, title);
    let hand_off = HandOff {
        commit: format!("{title}-1"),
        base: String::from("base"),
        checked: json!({}),
        checks: json!([]),
        scope: None,
    };
    let mut tracker = Tracker::new(store);
    tracker.hand_off(id, 1, &hand_off, hour(0)).unwrap();
    let taken = tracker.take(hour(0), None, &LanderTakes::Every).unwrap();
    assert_eq!(taken.unwrap().unit.id, id);
    id
}

fn starts_a_job(world: &World, store: &mut Store) {
    let request = jobs::Request {
        merge_check: false,
        sandbox: None,
        command: vec![format!("{}/check", world.old.root.display())],
        dir: world.old.root.clone(),
        env: BTreeMap::new(),
        output_dir: world.old.state().join(lane::JOBS_DIR),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        stop_timeout: lane::DEFAULT_STOP_TIMEOUT,
        time_limit: None,
        tag: None,
    };
    let mut jobs = Jobs::new(store, &world.os);
    let job = jobs.launch(&request, "lane-1", hour(0)).unwrap();
    assert!(!job.state.is_final());
}

fn plans(world: &World, store: &mut Store) {
    let acting = Acting::new(OWNER_ACTOR, "").unwrap();
    let id = PlannedCommands::new(store)
        .acting(&acting)
        .plan(&[String::from("down")], hour(5), hour(1))
        .unwrap()
        .id;
    let timer = TimedCommand {
        name: crate::up::planned_command_name(store, id).unwrap(),
        description: String::new(),
        at: hour(5),
        command: Vec::new(),
        dir: world.old.root.clone(),
        env: BTreeMap::new(),
        unset: Vec::new(),
        output: PathBuf::new(),
    };
    world.os.set_timer(&timer).unwrap();
}

fn keeps_an_entry_and_begins_another(state: &Path) {
    let mut cache = cache::Cache::open(state).unwrap();
    for (value, commits) in [("kept", true), ("begun", false)] {
        let key = cache.key("tools").unwrap().value("of", value);
        let cache::Entry::Miss(writer) = cache.entry(&key.build().unwrap()).unwrap() else {
            panic!("a cold key is a miss");
        };
        if commits {
            let made = writer.scratch_dir().unwrap();
            writer.commit(&made).unwrap();
        } else {
            std::mem::forget(writer);
        }
    }
}

#[test]
fn a_factory_restored_in_another_checkout_holds_its_units_and_nothing_of_the_old_folder() {
    let world = World::new();
    let mut store = world.old.store();
    let stuck = claims(&mut store, "stuck");
    Tracker::new(&mut store)
        .escalate(stuck, 1, "needs a person", hour(0))
        .unwrap();
    let landing = lands(&mut store, "landing");
    let claimed = claims(&mut store, "claimed");
    let queued = Tracker::new(&mut store)
        .add(
            &format!("read {}/notes", world.old.root.display()),
            "",
            "unit",
            hour(0),
        )
        .unwrap();
    let up = tracker::Up {
        lanes: Some(1),
        ..tracker::Up::default()
    };
    Runs::new(&mut store).up(&up, hour(0)).unwrap();
    starts_a_job(&world, &mut store);
    plans(&world, &mut store);
    let branch = branch_of(&store, claimed);
    let commit = commit_on(&world.old.root, &branch, "main");
    let old_id = store.id();
    drop(store);
    keeps_an_entry_and_begins_another(&world.old.state());

    let backup = world.backs_up(hour(1));
    std::fs::remove_dir_all(world.old.root.parent().unwrap()).unwrap();
    let to = world.another();
    let restored = world
        .restores(&backup, &to, (false, false), hour(4))
        .unwrap();

    let mut store = open_store(&to.state(), hour(4)).unwrap();
    assert_eq!(store.id(), old_id);
    let state_of = |store: &mut Store, id| Tracker::new(store).show(id).unwrap().0.state;
    assert_eq!(state_of(&mut store, stuck), State::Stuck);
    assert_eq!(state_of(&mut store, landing), State::ReadyToLand);
    assert_eq!(state_of(&mut store, claimed), State::Queued);
    assert_eq!(state_of(&mut store, queued), State::Queued);
    let not_counted: Vec<i64> = store
        .sql()
        .unwrap()
        .prepare("SELECT unit FROM attempt_not_counted")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(not_counted, [claimed.0]);
    assert_eq!(branch_of(&store, claimed), branch);
    assert_eq!(git(&to.root, &["rev-parse", &branch]), commit);
    assert!(Runs::new(&mut store).open_run().unwrap().is_none());
    let jobs = Jobs::new(&mut store, &world.os).list(None).unwrap();
    assert!(jobs.iter().all(|job| job.state.is_final()), "{jobs:?}");
    let entries = cache::entries_in(store.sql().unwrap(), None).unwrap();
    let states: Vec<_> = entries.iter().map(|entry| entry.state).collect();
    assert_eq!(states, [machines::entry::State::Absent; 2]);
    drop(store);

    let old = world.old.root.display().to_string();
    let left: Vec<String> = every_text_in(&to.database())
        .lines()
        .filter(|text| text.contains(&old))
        .map(str::to_owned)
        .collect();
    assert_eq!(left, Vec::<String>::new());
    let handed: Vec<UnitId> = restored.handed_back.iter().map(|unit| unit.unit).collect();
    assert_eq!(handed, [landing, claimed]);
    assert_eq!(restored.planned_not_kept[0].words, ["down"]);
    let said = restored.human();
    for part in [
        "3h old",
        "\"claimed\": was claimed, is queued now",
        "  down at",
        "the original must not run on",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(!to.state().join(super::STAGING).exists());
}

#[test]
fn a_state_here_stays_unless_it_is_replaced_and_is_then_set_aside_whole() {
    let world = World::new();
    let backup = world.backs_up(hour(1));
    let mut store = world.old.store();
    let since = Tracker::new(&mut store)
        .add("since the backup", "", "unit", hour(2))
        .unwrap();
    plans(&world, &mut store);
    drop(store);
    let kept = world.old.state().join("jobs");
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(kept.join("1.out"), "said").unwrap();
    let ignore = world.old.state().join(IGNORE_FILE);
    std::fs::write(&ignore, "own").unwrap();

    let refused = world.refused(&backup, &world.old, false);
    assert!(refused.contains("Add --replace"), "{refused}");
    assert!(world.old.database().exists());

    assert_eq!(world.os.timers().len(), 1);

    let restored = world
        .restores(&backup, &world.old, (true, false), hour(3))
        .unwrap();
    assert!(world.os.timers().is_empty());
    assert_eq!(std::fs::read_to_string(&ignore).unwrap(), "own");
    let aside = restored.set_aside.unwrap();
    assert!(aside.starts_with(world.old.state().join("set-aside")));
    assert_eq!(
        std::fs::read_to_string(aside.join("jobs/1.out")).unwrap(),
        "said"
    );
    let mut before =
        crate::commands::open_a_store_of_a_test(&aside.join(DATABASE_FILE), uuid::Uuid::nil());
    assert!(Tracker::new(&mut before).show(since).is_ok());
    let mut now = world.old.store();
    assert!(Tracker::new(&mut now).list(None).unwrap().is_empty());
    assert_ne!(
        tracker::branch_tag(now.sql().unwrap()).unwrap(),
        tracker::branch_tag(before.sql().unwrap()).unwrap(),
        "a unit added now has another branch than one the replaced state gave the same id"
    );
    assert_ne!(now.sessions_from(), before.sessions_from());
}

#[test]
fn an_open_run_or_a_claim_here_refuses_even_a_replacing_restore() {
    let world = World::new();
    let backup = world.backs_up(hour(1));
    let mut store = world.old.store();
    claims(&mut store, "held");
    let while_claimed = world.restores(&backup, &world.old, (true, false), hour(0));
    let refused = format!("{:#}", while_claimed.unwrap_err());
    assert!(
        refused.contains("lane-1 holds unit") && !refused.contains("is open"),
        "{refused}"
    );
    Runs::new(&mut store)
        .up(
            &tracker::Up {
                lanes: Some(1),
                ..tracker::Up::default()
            },
            hour(0),
        )
        .unwrap();
    drop(store);
    let before = every_text_in(&world.old.database());
    let refused = world.refused(&backup, &world.old, true);
    assert!(refused.contains("run 1 is open"), "{refused}");
    assert_eq!(every_text_in(&world.old.database()), before);
}

#[test]
fn a_moved_copy_shares_no_service_with_the_original_and_an_unmoved_one_waits_for_it_to_stop() {
    let world = World::new();
    let original = world.old.store();
    let keeper = crate::up::keeper_name(&original).unwrap();
    let backup = world.backs_up(hour(1));
    world.os.set(
        &keeper,
        Observed::Running {
            pid: 1,
            memory_in_use: None,
        },
    );
    let to = world.another();
    let refused = world.refused(&backup, &to, false);
    assert!(refused.contains("add --moved"), "{refused}");
    assert!(!to.state().exists());

    let restored = world
        .restores(&backup, &to, (false, true), hour(2))
        .unwrap();
    let copy = open_store(&to.state(), hour(2)).unwrap();
    assert_eq!(restored.store, copy.id().to_string());
    assert_ne!(crate::up::keeper_name(&copy).unwrap(), keeper);
    let prefix = |store: &Store| jobs::name_prefix(&store.id().to_string());
    assert_ne!(prefix(&copy), prefix(&original));
}

#[test]
fn branches_here_move_to_the_backups_commits_without_losing_a_commit() {
    let world = World::new();
    let mut store = world.old.store();
    let (ahead, apart) = (claims(&mut store, "ahead"), claims(&mut store, "apart"));
    let (ahead, apart) = (branch_of(&store, ahead), branch_of(&store, apart));
    drop(store);
    let root = &world.old.root;
    let backed_up = commit_on(root, &ahead, "main");
    let apart_then = commit_on(root, &apart, "main");
    let start_then = commit_on(root, "refs/wf/start/1.1", "main");
    let backup = world.backs_up(hour(1));
    let further = commit_on(root, &ahead, &backed_up);
    let apart_now = git(root, &["rev-parse", "main"]);
    git(root, &["update-ref", &apart, &apart_now]);
    git(root, &["update-ref", "-d", "refs/wf/start/1.1"]);
    let stray = commit_on(root, "refs/wf/start/9.1", "main");
    std::fs::remove_file(world.old.database()).unwrap();

    let elsewhere = world.dir.path().join("elsewhere");
    let short = apart.strip_prefix("refs/heads/").unwrap();
    git(
        root,
        &["worktree", "add", "-q", &elsewhere.to_string_lossy(), short],
    );
    let refused = world.refused(&backup, &world.old, false);
    assert!(refused.contains("has it checked out"), "{refused}");
    assert_eq!(git(root, &["rev-parse", &apart]), apart_now);
    git(root, &["worktree", "remove", &elsewhere.to_string_lossy()]);

    let restored = world
        .restores(&backup, &world.old, (false, false), hour(2))
        .unwrap();
    let at = |name: &str| git(root, &["rev-parse", name]);
    assert_eq!(at(&ahead), further);
    assert_eq!(at(&apart), apart_then);
    assert_eq!(at("refs/wf/start/1.1"), start_then);
    let left = git(root, &["for-each-ref", "refs/wf/start/9.1"]);
    assert_eq!(left, "");
    let aside: Vec<(&str, String)> = restored
        .refs_set_aside
        .iter()
        .map(|aside| (aside.name.as_str(), at(&aside.kept_as)))
        .collect();
    assert_eq!(
        aside,
        [(apart.as_str(), apart_now), ("refs/wf/start/9.1", stray)]
    );
    assert_eq!(restored.branches_ahead, [ahead.replace("refs/heads/", "")]);
}

#[test]
fn a_restore_cut_off_while_it_set_the_state_aside_is_ended_by_running_it_again() {
    let world = World::new();
    let backup = world.backs_up(hour(1));
    let state = world.old.state();
    let going = state.join("set-aside").join(super::BEING_SET_ASIDE);
    std::fs::create_dir_all(&going).unwrap();
    std::fs::rename(state.join(LOG_FILE), going.join(LOG_FILE)).unwrap();
    std::fs::create_dir_all(state.join(super::STAGING)).unwrap();
    std::fs::write(state.join(super::STAGING).join("half"), "").unwrap();

    let restored = world
        .restores(&backup, &world.old, (true, false), hour(2))
        .unwrap();
    let aside = restored.set_aside.unwrap();
    assert!(aside.join(LOG_FILE).exists() && aside.join(DATABASE_FILE).exists());
    assert!(!going.exists() && !state.join("half").exists());
    assert!(state.join(LOG_FILE).exists() && world.old.database().exists());
}

#[test]
fn a_backup_of_an_older_schema_is_restored_at_this_ones() {
    let world = World::new();
    let mut store = world.old.store();
    let claimed = claims(&mut store, "claimed");
    drop(store);
    store::rewrite_as_of(&world.old.database(), "run_stack_lander").unwrap();
    let backup = world.backs_up(hour(1));
    let to = world.another();
    world
        .restores(&backup, &to, (false, false), hour(2))
        .unwrap();
    assert_eq!(
        store::identify(&to.database()).unwrap().schema,
        store::SCHEMA_VERSION
    );
    let mut store = to.store();
    let unit = Tracker::new(&mut store).show(claimed).unwrap().0;
    assert_eq!(unit.state, State::Queued);
}

#[test]
fn what_is_no_backup_of_this_factory_is_refused_with_the_way_on() {
    let world = World::new();
    let backup = world.backs_up(hour(1));
    let to = world.another();
    let refused = world.refused(backup.parent().unwrap(), &to, false);
    assert!(
        refused.contains("one of the folders that backup made"),
        "{refused}"
    );

    let about = backup.join(ABOUT_FILE);
    let whole = std::fs::read_to_string(&about).unwrap();
    let mut without: serde_json::Value = serde_json::from_str(&whole).unwrap();
    without.as_object_mut().unwrap().remove("folders");
    std::fs::write(&about, without.to_string()).unwrap();
    let refused = world.refused(&backup, &to, false);
    assert!(refused.contains(r#""folders": {"checkout""#), "{refused}");
    std::fs::write(&about, whole.replace("\"toy\"", "\"other\"")).unwrap();
    let refused = world.refused(&backup, &to, false);
    assert!(refused.contains("a backup of other"), "{refused}");
    assert!(!to.database().exists());
}

#[test]
fn restore_a_picture_attached_to_queued_work_without_the_original_state() {
    let world = World::new();
    let picture = b"\x89PNG\r\n\x1a\nexample";
    let name = lane::keep_picture(&world.old.state(), picture).unwrap();
    let link = lane::picture_link(&name, "before");
    Tracker::new(&mut world.old.store())
        .add("fix it", &link, "unit", hour(0))
        .unwrap();
    let backup = world.backs_up(hour(1));
    std::fs::remove_dir_all(world.old.state()).unwrap();
    let to = world.another();
    world
        .restores(&backup, &to, (false, true), hour(2))
        .unwrap();
    let file = to.state().join(lane::PICTURES_DIR).join(name);
    assert_eq!(
        std::fs::read(file).expect("restore the queued picture from the backup"),
        picture
    );
}
