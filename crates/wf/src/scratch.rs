use std::fs::Metadata;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::Context;
use jiff::{SignedDuration, Timestamp};
use lane::SessionIds;
use os::{DiskUse, DiskWalk};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use strum::IntoEnumIterator;

use crate::cache_view::day_time;
use crate::cli::ScratchCommand;
use crate::commands::table;
use crate::disk_usage::in_words;
use crate::hook::Step;
use crate::output::{Output, Render};

pub const SCRATCH_DIR: &str = "scratch";
pub const SCRATCH_DIRS: [&str; 3] = [NEW_DIR, SHARED_DIR, LEAVING_DIR];
const NEW_DIR: &str = "scratch/new";
const SHARED_DIR: &str = "scratch/shared";
const LEAVING_DIR: &str = "scratch/leaving";
const LOCK: &str = "scratch/lock";
const MADE: &str = ".made.json";
const CHECKOUT_KEY: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, strum::EnumIter)]
#[serde(rename_all = "snake_case")]
enum Kind {
    New,
    Shared,
}

impl Kind {
    fn dir(self) -> &'static str {
        match self {
            Kind::New => NEW_DIR,
            Kind::Shared => SHARED_DIR,
        }
    }

    fn stays_unchanged_for(self) -> SignedDuration {
        let days = match self {
            Kind::New => 7,
            Kind::Shared => 30,
        };
        SignedDuration::from_hours(days * 24)
    }
}

pub fn is_in_a_scratch_folder(within_the_state_dir: &Path) -> bool {
    Kind::iter().any(|kind| {
        within_the_state_dir
            .strip_prefix(kind.dir())
            .is_ok_and(|rest| rest.components().count() >= 2)
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Asker {
    checkout: Option<PathBuf>,
    session: Option<String>,
}

impl Asker {
    fn here(state_dir: &Path) -> Asker {
        let is_in_scratch = std::env::current_dir().is_ok_and(|folder| {
            state_dir
                .join(SCRATCH_DIR)
                .canonicalize()
                .is_ok_and(|scratch| folder.starts_with(scratch))
        });
        Asker {
            checkout: (!is_in_scratch)
                .then(crate::logging::toplevel_by_files_or_git)
                .flatten(),
            session: session_named_in(
                Step::of_this_process().map(|step| (step.unit.0, step.attempt)),
                |name| std::env::var(name).ok(),
            ),
        }
    }
}

fn session_named_in(
    step: Option<(i64, u32)>,
    vars: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    if let Some((unit, attempt)) = step {
        return Some(format!("unit {unit}, attempt {attempt}"));
    }
    let ids = SessionIds {
        codex_thread: vars(lane::CODEX_THREAD_VAR).filter(|id| !id.trim().is_empty()),
        ..SessionIds::of(vars)
    };
    let is_named_itself = ids.session.is_some() || ids.codex_thread.is_some();
    SessionIds {
        thread: ids.thread.filter(|_| !is_named_itself),
        ..ids
    }
    .holder()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Made {
    name: String,
    checkout: Option<String>,
    session: Option<String>,
    at: Timestamp,
}

impl Made {
    fn write(name: &str, asker: &Asker, holder: &Path, now: Timestamp) -> anyhow::Result<()> {
        let made = Made {
            name: name.to_owned(),
            checkout: asker
                .checkout
                .as_ref()
                .map(|checkout| checkout.to_string_lossy().into_owned()),
            session: asker.session.clone(),
            at: now,
        };
        std::fs::write(holder.join(MADE), serde_json::to_vec(&made)?)
            .with_context(|| format!("cannot write in {}", holder.display()))
    }

    fn read(holder: &Path) -> Option<Made> {
        serde_json::from_slice(&std::fs::read(holder.join(MADE)).ok()?).ok()
    }
}

struct Scratch {
    state_dir: PathBuf,
    now: Timestamp,
}

impl Scratch {
    fn in_state(state_dir: &Path, now: Timestamp) -> anyhow::Result<Scratch> {
        Ok(Scratch {
            state_dir: std::path::absolute(state_dir)?,
            now,
        })
    }

    fn make_dir(&self, dir: &str) -> anyhow::Result<PathBuf> {
        let dir = self.state_dir.join(dir);
        std::fs::create_dir_all(&dir).with_context(|| format!("cannot make {}", dir.display()))?;
        Ok(dir)
    }

    fn lock(&self) -> anyhow::Result<std::fs::File> {
        self.make_dir(SCRATCH_DIR)?;
        let path = self.state_dir.join(LOCK);
        let cannot = || format!("cannot lock {}", path.display());
        let file = std::fs::File::options()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(cannot)?;
        file.lock().with_context(cannot)?;
        Ok(file)
    }

    fn new_folder(&self, name: &str, asker: &Asker) -> anyhow::Result<PathBuf> {
        let dir = self.make_dir(NEW_DIR)?;
        let holder = tempfile::Builder::new()
            .prefix(&format!("{name}-"))
            .tempdir_in(&dir)
            .with_context(|| format!("cannot make a folder in {}", dir.display()))?;
        Made::write(name, asker, holder.path(), self.now)?;
        let folder = holder.path().join(name);
        std::fs::create_dir(&folder)
            .with_context(|| format!("cannot make {}", folder.display()))?;
        let _stays = holder.keep();
        log_made(Kind::New, &folder);
        Ok(folder)
    }

    fn shared_folder(&self, name: &str, asker: &Asker) -> anyhow::Result<PathBuf> {
        let checkout = asker.checkout.as_deref().context(
            "a shared scratch folder belongs to a checkout, and this directory is in none: run it in the checkout",
        )?;
        let digest = format!("{:x}", Sha256::digest(checkout.as_os_str().as_bytes()));
        let _one_at_a_time = self.lock()?;
        let holder = self
            .make_dir(SHARED_DIR)?
            .join(format!("{name}-{}", &digest[..CHECKOUT_KEY]));
        let folder = holder.join(name);
        let is_there = folder.is_dir();
        std::fs::create_dir_all(&folder)
            .with_context(|| format!("cannot make {}", folder.display()))?;
        if !holder.join(MADE).exists() {
            Made::write(name, asker, &holder, self.now)?;
        }
        std::fs::File::open(&holder)
            .and_then(|holder| holder.set_modified(as_file_time(self.now)))
            .with_context(|| format!("cannot note the use of {}", holder.display()))?;
        if !is_there {
            log_made(Kind::Shared, &folder);
        }
        Ok(folder)
    }

    fn holders(&self, dir: &str) -> anyhow::Result<Vec<PathBuf>> {
        let dir = self.state_dir.join(dir);
        let cannot = || format!("cannot list {}", dir.display());
        let listing = match std::fs::read_dir(&dir) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            listing => listing.with_context(cannot)?,
        };
        let mut holders = Vec::new();
        for listed in listing {
            let listed = listed.with_context(cannot)?;
            if listed.file_type().is_ok_and(|kind| kind.is_dir()) {
                holders.push(listed.path());
            }
        }
        Ok(holders)
    }

    fn list(&self) -> anyhow::Result<Folders> {
        let mut folders = Vec::new();
        for kind in Kind::iter() {
            for holder in self.holders(kind.dir())? {
                let made = Made::read(&holder);
                let path = made
                    .as_ref()
                    .map_or_else(|| holder.clone(), |made| holder.join(&made.name));
                let (name, checkout, made_by, made_at) = match made {
                    Some(made) => (Some(made.name), made.checkout, made.session, Some(made.at)),
                    None => (None, None, None, None),
                };
                folders.push(Folder {
                    kind,
                    name,
                    checkout,
                    made_by,
                    made_at,
                    last_use: last_change(&holder, self.now, Timestamp::MAX)
                        .ok()
                        .flatten(),
                    used: DiskWalk::default().measure(&path),
                    path,
                });
            }
        }
        folders.sort_by_key(|folder| (folder.kind, std::cmp::Reverse(folder.last_use)));
        Ok(Folders { folders })
    }

    fn is_unused(&self, kind: Kind, holder: &Path) -> std::io::Result<bool> {
        let since = self.now - kind.stays_unchanged_for();
        let last = last_change(holder, self.now, since)?;
        Ok(last.is_some_and(|last| last < since))
    }

    fn set_aside(&self, kind: Kind, holder: &Path) -> anyhow::Result<Option<PathBuf>> {
        let _nobody_asks_for_it_now = self.lock()?;
        if !self.is_unused(kind, holder)? {
            return Ok(None);
        }
        let aside = self
            .make_dir(LEAVING_DIR)?
            .join(uuid::Uuid::now_v7().simple().to_string());
        std::fs::rename(holder, &aside)?;
        tracing::info!(name: "scratch.removed", path = %holder.display(), "scratch.removed");
        Ok(Some(aside))
    }

    fn remove_unused(&self) -> anyhow::Result<()> {
        for left in self.holders(LEAVING_DIR)? {
            remove(&left);
        }
        for kind in Kind::iter() {
            for holder in self.holders(kind.dir())? {
                let aside = self
                    .is_unused(kind, &holder)
                    .map_err(anyhow::Error::from)
                    .and_then(|unused| {
                        if unused {
                            self.set_aside(kind, &holder)
                        } else {
                            Ok(None)
                        }
                    });
                match aside {
                    Ok(Some(aside)) => remove(&aside),
                    Ok(None) => {}
                    Err(why) => log_kept(&holder, &why),
                }
            }
        }
        Ok(())
    }
}

fn remove(aside: &Path) {
    match os::remove_tree(aside) {
        Err(error) if error.kind() != ErrorKind::NotFound => log_kept(aside, &error.into()),
        _ => {}
    }
}

fn log_made(kind: Kind, folder: &Path) {
    tracing::info!(name: "scratch.made", ?kind, path = %folder.display(), "scratch.made");
}

fn log_kept(path: &Path, why: &anyhow::Error) {
    tracing::warn!(name: "scratch.not_removed", path = %path.display(), why = format!("{why:#}"), "scratch.not_removed");
}

fn last_change(
    top: &Path,
    now: Timestamp,
    recent_enough: Timestamp,
) -> std::io::Result<Option<Timestamp>> {
    let mut last = None;
    let mut left = vec![top.to_path_buf()];
    while let Some(path) = left.pop() {
        let Some(found) = unless_gone(path.symlink_metadata())? else {
            continue;
        };
        last = last.max(changed_at(&found, now));
        if last >= Some(recent_enough) {
            break;
        }
        if found.is_dir() {
            for listed in unless_gone(std::fs::read_dir(&path))?.into_iter().flatten() {
                left.push(listed?.path());
            }
        }
    }
    Ok(last)
}

fn as_file_time(at: Timestamp) -> SystemTime {
    SystemTime::UNIX_EPOCH + at.duration_since(Timestamp::UNIX_EPOCH).unsigned_abs()
}

fn unless_gone<T>(asked: std::io::Result<T>) -> std::io::Result<Option<T>> {
    match asked {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        asked => asked.map(Some),
    }
}

fn changed_at(found: &Metadata, now: Timestamp) -> Option<Timestamp> {
    let at = |seconds, nanoseconds| {
        Timestamp::new(seconds, i32::try_from(nanoseconds).unwrap_or(0)).ok()
    };
    let written = at(found.mtime(), found.mtime_nsec()).filter(|written| *written <= now);
    written.max(at(found.ctime(), found.ctime_nsec()))
}

pub fn begin_to_remove_unused(state_dir: PathBuf, now: Timestamp, span: tracing::Span) {
    let begun = std::thread::Builder::new()
        .name(String::from("scratch"))
        .spawn(move || {
            let _entered = span.enter();
            let removed =
                Scratch::in_state(&state_dir, now).and_then(|scratch| scratch.remove_unused());
            if let Err(why) = removed {
                log_kept(&state_dir.join(SCRATCH_DIR), &why);
            }
        });
    if let Err(error) = begun {
        tracing::warn!(name: "scratch.pass_not_begun", why = %error, "scratch.pass_not_begun");
    }
}

#[derive(Debug, Serialize)]
struct Printed {
    path: PathBuf,
}

impl Render for Printed {
    fn human(&self) -> String {
        self.path.display().to_string()
    }
}

#[derive(Debug, Serialize)]
struct Folder {
    path: PathBuf,
    kind: Kind,
    name: Option<String>,
    checkout: Option<String>,
    made_by: Option<String>,
    made_at: Option<Timestamp>,
    last_use: Option<Timestamp>,
    #[serde(flatten)]
    used: DiskUse,
}

#[derive(Debug, Serialize)]
struct Folders {
    folders: Vec<Folder>,
}

impl Render for Folders {
    fn human(&self) -> String {
        if self.folders.is_empty() {
            return String::from("there are no scratch folders\n");
        }
        let mut rows = vec![["SIZE", "LAST USE", "MADE BY", "KIND", "PATH"].map(String::from)];
        rows.extend(self.folders.iter().map(|folder| {
            [
                in_words(&folder.used),
                folder
                    .last_use
                    .map_or_else(|| String::from("not known"), day_time),
                folder
                    .made_by
                    .clone()
                    .unwrap_or_else(|| String::from("not known")),
                match (folder.kind, &folder.checkout) {
                    (Kind::New, _) => String::from("new"),
                    (Kind::Shared, Some(checkout)) => format!("shared in {checkout}"),
                    (Kind::Shared, None) => String::from("shared"),
                },
                folder.path.display().to_string(),
            ]
        }));
        table(&rows)
    }
}

pub fn execute(
    command: &ScratchCommand,
    state_dir: &Path,
    now: Timestamp,
    out: Output,
) -> anyhow::Result<()> {
    let scratch = Scratch::in_state(state_dir, now)?;
    let asker = || Asker::here(&scratch.state_dir);
    let path = match command {
        ScratchCommand::New { name } => scratch.new_folder(name, &asker())?,
        ScratchCommand::Shared { name } => scratch.shared_folder(name, &asker())?,
        ScratchCommand::List => return out.show(&scratch.list()?),
    };
    out.show(&Printed { path })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};

    use jiff::{SignedDuration, Timestamp};

    use super::{
        Asker, Kind, SCRATCH_DIRS, Scratch, as_file_time, is_in_a_scratch_folder, session_named_in,
    };
    use crate::disk_usage::DiskUsage;

    struct World {
        dir: tempfile::TempDir,
        made_at: Timestamp,
    }

    fn days(days: i64) -> SignedDuration {
        SignedDuration::from_hours(days * 24)
    }

    fn asks_in(checkout: &str) -> Asker {
        Asker {
            checkout: Some(PathBuf::from(checkout)),
            session: Some(String::from("claude:s1")),
        }
    }

    impl World {
        fn new() -> World {
            let dir = tempfile::tempdir().unwrap();
            let found = dir.path().metadata().unwrap().modified().unwrap();
            World {
                made_at: Timestamp::try_from(found).unwrap() + SignedDuration::from_mins(1),
                dir,
            }
        }

        fn after(&self, passed: SignedDuration) -> Scratch {
            Scratch::in_state(self.dir.path(), self.made_at + passed).unwrap()
        }

        fn changed(&self, file: &Path, passed: SignedDuration) {
            std::fs::write(file, "a").unwrap();
            std::fs::File::options()
                .write(true)
                .open(file)
                .unwrap()
                .set_modified(as_file_time(self.made_at + passed))
                .unwrap();
        }
    }

    #[test]
    fn one_session_that_makes_two_new_folders_of_one_name_at_once_gets_two() {
        let world = World::new();
        let made: BTreeSet<PathBuf> = std::thread::scope(|threads| {
            let making: Vec<_> = (0..8)
                .map(|_| {
                    threads.spawn(|| {
                        let scratch = world.after(SignedDuration::ZERO);
                        scratch.new_folder("data", &asks_in("/a")).unwrap()
                    })
                })
                .collect();
            making.into_iter().map(|one| one.join().unwrap()).collect()
        });
        assert_eq!(made.len(), 8);
        for folder in &made {
            assert!(folder.ends_with("data") && folder.is_dir(), "{folder:?}");
            assert_eq!(folder.read_dir().unwrap().count(), 0);
        }
    }

    #[test]
    fn a_shared_folder_is_one_for_each_name_and_checkout() {
        let world = World::new();
        let scratch = world.after(SignedDuration::ZERO);
        let shared = |name, checkout| scratch.shared_folder(name, &asks_in(checkout)).unwrap();
        let first = shared("notes", "/a");
        std::fs::write(first.join("left"), "for the next").unwrap();
        assert_eq!(shared("notes", "/a"), first);
        assert_eq!(
            std::fs::read_to_string(first.join("left")).unwrap(),
            "for the next"
        );
        assert_ne!(shared("notes", "/b"), first);
        assert_ne!(shared("plans", "/a"), first);
        let nowhere = scratch.shared_folder("notes", &Asker::default());
        assert!(
            nowhere
                .unwrap_err()
                .to_string()
                .contains("run it in the checkout")
        );
    }

    #[test]
    fn a_folder_goes_once_nothing_in_it_changed_for_7_days_or_30_when_shared() {
        let world = World::new();
        let begins = world.after(SignedDuration::ZERO);
        let new = begins.new_folder("data", &asks_in("/a")).unwrap();
        let shared = begins.shared_folder("data", &asks_in("/a")).unwrap();
        for (passed, stay) in [(6, (true, true)), (8, (false, true)), (31, (false, false))] {
            world.after(days(passed)).remove_unused().unwrap();
            assert_eq!((new.exists(), shared.exists()), stay, "day {passed}");
        }
        for dir in SCRATCH_DIRS {
            assert!(begins.holders(dir).unwrap().is_empty(), "{dir}");
        }
    }

    #[test]
    fn an_old_folder_in_which_a_file_changed_yesterday_stays() {
        let world = World::new();
        let begins = world.after(SignedDuration::ZERO);
        let new = begins.new_folder("data", &asks_in("/a")).unwrap();
        let shared = begins.shared_folder("data", &asks_in("/a")).unwrap();
        for folder in [&new, &shared] {
            std::fs::create_dir_all(folder.join("deep/er")).unwrap();
            world.changed(&folder.join("deep/er/calls.db"), days(99));
        }
        let later = world.after(days(100));
        later.remove_unused().unwrap();
        assert!(new.exists() && shared.exists());
        let used: Vec<_> = later.list().unwrap().folders;
        assert!(
            used.iter()
                .all(|folder| folder.last_use == Some(world.made_at + days(99))),
            "{used:?}"
        );
        world.after(days(107)).remove_unused().unwrap();
        assert!(!new.exists() && shared.exists());
    }

    #[test]
    fn a_time_yet_to_come_on_a_file_does_not_keep_its_folder() {
        let world = World::new();
        let begins = world.after(SignedDuration::ZERO);
        let new = begins.new_folder("data", &asks_in("/a")).unwrap();
        world.changed(&new.join("a"), days(3000));
        world.after(days(8)).remove_unused().unwrap();
        assert!(!new.exists());
    }

    #[test]
    fn a_shared_folder_asked_for_again_is_in_use() {
        let world = World::new();
        let shared = |passed| {
            let scratch = world.after(days(passed));
            scratch.shared_folder("notes", &asks_in("/a")).unwrap()
        };
        let first = shared(0);
        assert_eq!(shared(31), first);
        world.after(days(32)).remove_unused().unwrap();
        assert!(first.exists());
    }

    #[test]
    fn removing_a_folder_leaves_what_a_link_in_it_points_at() {
        let world = World::new();
        let outside = world.dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("kept"), "a").unwrap();
        let begins = world.after(SignedDuration::ZERO);
        let new = begins.new_folder("data", &asks_in("/a")).unwrap();
        symlink(&outside, new.join("folder")).unwrap();
        symlink(outside.join("kept"), new.join("file")).unwrap();
        let closed = new.join("closed");
        std::fs::create_dir(&closed).unwrap();
        symlink(&outside, closed.join("folder")).unwrap();
        let mode = || outside.metadata().unwrap().permissions().mode();
        let before = mode();
        let mut read_only = closed.metadata().unwrap().permissions();
        read_only.set_readonly(true);
        std::fs::set_permissions(&closed, read_only).unwrap();
        world.after(days(8)).remove_unused().unwrap();
        assert!(!new.exists());
        assert_eq!(begins.holders(super::LEAVING_DIR).unwrap().len(), 0);
        assert_eq!(std::fs::read_to_string(outside.join("kept")).unwrap(), "a");
        assert_eq!(mode(), before);
    }

    #[test]
    fn what_a_stopped_pass_left_is_removed_by_the_next() {
        let world = World::new();
        let left = world.dir.path().join(super::LEAVING_DIR).join("a/data");
        std::fs::create_dir_all(&left).unwrap();
        world.after(SignedDuration::ZERO).remove_unused().unwrap();
        assert!(!left.exists());
    }

    #[test]
    fn the_list_and_the_disk_reading_count_what_the_folders_hold() {
        let world = World::new();
        let scratch = world.after(SignedDuration::ZERO);
        let new = scratch.new_folder("data", &asks_in("/a")).unwrap();
        scratch
            .shared_folder(
                "notes",
                &Asker {
                    session: None,
                    ..asks_in("/b")
                },
            )
            .unwrap();
        std::fs::write(new.join("large"), vec![7; 1 << 20]).unwrap();
        let listed = scratch.list().unwrap().folders;
        let shown: Vec<_> = listed
            .iter()
            .map(|folder| {
                (
                    folder.kind,
                    folder.name.as_deref(),
                    folder.made_by.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                (Kind::New, Some("data"), Some("claude:s1")),
                (Kind::Shared, Some("notes"), None),
            ]
        );
        assert_eq!(listed[0].path, new);
        assert!(listed[0].used.bytes >= 1 << 20);
        let state = world.dir.path().join("state.db");
        let mut store = crate::commands::open_a_store_of_a_test(&state, uuid::Uuid::from_u128(1));
        let shown = DiskUsage::measured_now(&mut store, world.made_at).unwrap();
        let human = shown.human();
        assert!(human.contains("  scratch folders: "), "{human}");
        let DiskUsage::Measured { kept, .. } = shown else {
            panic!("it was just measured");
        };
        assert_eq!(kept.scratch_folders.count, 2);
        assert!(kept.scratch_folders.used.bytes >= 1 << 20);
        assert_eq!(kept.total.bytes, kept.scratch_folders.used.bytes);
    }

    #[test]
    fn the_session_is_named_by_its_own_id_before_the_thread_it_runs_in() {
        let named = |step, set: &[(&str, &str)]| {
            session_named_in(step, |name| {
                set.iter()
                    .find(|(set, _)| *set == name)
                    .map(|(_, value)| (*value).to_owned())
            })
        };
        let claude = (lane::CLAUDE_SESSION_VAR, "s1");
        let thread = (lane::T3_THREAD_VAR, "t1");
        assert_eq!(named(None, &[]), None);
        assert_eq!(
            named(Some((5, 2)), &[claude]).as_deref(),
            Some("unit 5, attempt 2")
        );
        for (set, prefix, id) in [
            (&[claude, thread][..], lane::CLAUDE_HOLDER_PREFIX, "s1"),
            (&[thread], lane::T3_HOLDER_PREFIX, "t1"),
            (
                &[(lane::CODEX_THREAD_VAR, "c1"), thread],
                lane::CODEX_HOLDER_PREFIX,
                "c1",
            ),
        ] {
            assert_eq!(named(None, set), Some(format!("{prefix}{id}")));
        }
    }

    #[test]
    fn only_what_lies_in_a_folder_of_an_agent_is_the_agents() {
        for (path, is_the_agents) in [
            ("scratch/new/data-x/data", true),
            ("scratch/shared/data-x/data/a/b", true),
            ("scratch/new/data-x", false),
            ("scratch/new", false),
            ("scratch/lock", false),
            ("scratch/leaving/x/data", false),
            ("jobs/new/x/data", false),
        ] {
            assert_eq!(
                is_in_a_scratch_folder(Path::new(path)),
                is_the_agents,
                "{path}"
            );
        }
    }
}
