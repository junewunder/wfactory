#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use cache::{Cache, Entry, Error, Got, InputKind, Key, Trust};
use machines::entry::State;
use store::Store;
use uuid::Uuid;

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("state")).unwrap();
        drop(
            Store::open(
                &dir.path().join("state").join(cache::STATE_DATABASE),
                Uuid::from_u128(1),
            )
            .unwrap(),
        );
        World { dir }
    }

    fn path(&self, below: &str) -> std::path::PathBuf {
        self.dir.path().join(below)
    }

    fn cache(&self) -> Cache {
        Cache::open(&self.path("state")).unwrap()
    }

    fn write(&self, below: &str, text: &str) -> std::path::PathBuf {
        let at = self.path(below);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, text).unwrap();
        at
    }

    fn state_of(&self, key: &Key) -> State {
        let store = Store::open(
            &self.path("state").join(cache::STATE_DATABASE),
            Uuid::from_u128(1),
        )
        .unwrap();
        cache::state_of(store.sql().unwrap(), key.hex()).unwrap()
    }
}

fn key_of(cache: &Cache, source: &Path, toolchain: &str, depends: Option<&Key>) -> Key {
    let mut builder = cache
        .key("summary")
        .unwrap()
        .file(source)
        .value("toolchain", toolchain);
    if let Some(depends) = depends {
        builder = builder.depends_on(depends);
    }
    builder.build().unwrap()
}

#[test]
fn a_key_changes_with_a_files_content_a_stated_value_or_a_dependencys_key_and_with_nothing_else() {
    let world = World::new();
    let cache = world.cache();
    let source = world.write("src/lib.rs", "fn main() {}");
    let other_source = world.write("elsewhere/lib.rs", "fn main() {}");
    let dep = key_of(&cache, &world.write("dep/lib.rs", "dep"), "1.90", None);
    let other_dep = key_of(&cache, &world.write("dep2/lib.rs", "dep 2"), "1.90", None);
    let first = key_of(&cache, &source, "1.90", Some(&dep));
    assert_eq!(first.hex().len(), 64);
    assert_eq!(first, key_of(&cache, &source, "1.90", Some(&dep)));
    assert_eq!(
        first.hex(),
        key_of(&cache, &other_source, "1.90", Some(&dep)).hex(),
        "a file is keyed by its content, not its path"
    );
    assert_ne!(
        first.hex(),
        key_of(&cache, &source, "1.91", Some(&dep)).hex()
    );
    assert_ne!(
        first.hex(),
        key_of(&cache, &source, "1.90", Some(&other_dep)).hex()
    );
    world.write("src/lib.rs", "fn main() { changed() }");
    assert_ne!(
        first.hex(),
        key_of(&cache, &source, "1.90", Some(&dep)).hex()
    );
    assert_ne!(
        cache
            .key("summary")
            .unwrap()
            .value("a", "x")
            .build()
            .unwrap()
            .hex(),
        cache
            .key("summary")
            .unwrap()
            .value("b", "x")
            .build()
            .unwrap()
            .hex(),
        "a stated value is keyed by its name too"
    );
    assert_ne!(
        cache
            .key("summary")
            .unwrap()
            .value("a", "x")
            .build()
            .unwrap()
            .hex(),
        cache
            .key("report")
            .unwrap()
            .value("a", "x")
            .build()
            .unwrap()
            .hex(),
    );
    assert_eq!(first.trust(), Trust::PartlyStated);
    let hashed = cache.key("summary").unwrap().file(&source).build().unwrap();
    assert_eq!(hashed.trust(), Trust::HashedByWf);
    let kinds: Vec<InputKind> = first.inputs().iter().map(|input| input.kind).collect();
    assert_eq!(
        kinds,
        [InputKind::Content, InputKind::Value, InputKind::Entry]
    );
    assert!(matches!(
        cache.key("").unwrap().build(),
        Err(Error::UnnamedKey)
    ));
}

#[test]
fn a_folder_is_keyed_by_its_paths_contents_links_and_whether_a_file_may_run() {
    let world = World::new();
    let cache = world.cache();
    let folder = world.path("crate");
    world.write("crate/src/lib.rs", "pub fn f() {}");
    world.write("crate/build.sh", "#!/bin/sh");
    std::os::unix::fs::symlink("src/lib.rs", folder.join("link")).unwrap();
    let key = || cache.key("summary").unwrap().file(&folder).build().unwrap();
    let first = key();
    assert_eq!(first, key());
    std::fs::set_permissions(
        folder.join("build.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let runnable = key();
    assert_ne!(first.hex(), runnable.hex());
    std::fs::set_permissions(
        folder.join("build.sh"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    assert_eq!(
        runnable.hex(),
        key().hex(),
        "only whether a file may run is keyed"
    );
    std::fs::remove_file(folder.join("link")).unwrap();
    std::os::unix::fs::symlink("build.sh", folder.join("link")).unwrap();
    assert_ne!(runnable.hex(), key().hex());
    std::fs::remove_file(folder.join("link")).unwrap();
    std::os::unix::fs::symlink("src/lib.rs", folder.join("link")).unwrap();
    std::fs::rename(folder.join("src/lib.rs"), folder.join("src/main.rs")).unwrap();
    std::fs::remove_file(folder.join("link")).unwrap();
    std::os::unix::fs::symlink("src/lib.rs", folder.join("link")).unwrap();
    assert_ne!(
        runnable.hex(),
        key().hex(),
        "a renamed file changes the key"
    );
}

#[test]
fn a_miss_is_written_once_and_then_a_hit_gives_back_its_files_which_a_dependent_names_by_path() {
    let world = World::new();
    let mut cache = world.cache();
    let source = world.write("src/lib.rs", "pub fn f() {}");
    let key = key_of(&cache, &source, "1.90", None);
    let out = world.path("out/first");
    let got = cache
        .get_or_build(&key, &out, |scratch, out| -> Result<(), Error> {
            assert!(scratch.is_dir());
            std::fs::create_dir_all(out.join("deep")).unwrap();
            std::fs::write(out.join("deep/summary"), "inferred").unwrap();
            Ok(())
        })
        .unwrap();
    assert_eq!(got, Got::Built);
    assert_eq!(world.state_of(&key), State::Published);
    let copy = world.path("out/second");
    let got = cache
        .get_or_build(&key, &copy, |_, _| -> Result<(), Error> {
            panic!("a hit runs nothing")
        })
        .unwrap();
    assert_eq!(got, Got::Hit);
    assert_eq!(
        std::fs::read_to_string(copy.join("deep/summary")).unwrap(),
        "inferred"
    );
    let dependent = cache
        .key("report")
        .unwrap()
        .depends_on_copy(&copy)
        .build()
        .unwrap();
    assert_eq!(dependent.inputs()[0].digest, key.hex());
    assert_eq!(dependent.inputs()[0].name, "summary");
    assert_eq!(
        dependent.hex(),
        cache
            .key("report")
            .unwrap()
            .depends_on(&key)
            .build()
            .unwrap()
            .hex()
    );
    std::fs::write(copy.join("deep/summary"), "edited").unwrap();
    assert!(matches!(
        cache.key("report").unwrap().depends_on_copy(&copy).build(),
        Err(Error::CopyChanged { file, .. }) if file == "deep/summary"
    ));
    assert!(matches!(
        cache
            .key("report")
            .unwrap()
            .depends_on_copy(world.path("src"))
            .build(),
        Err(Error::NotACopy { .. })
    ));
}

#[test]
fn a_file_changed_between_the_key_and_commit_commits_nothing_and_the_error_names_it() {
    let world = World::new();
    let mut cache = world.cache();
    let source = world.write("src/lib.rs", "before");
    let key = key_of(&cache, &source, "1.90", None);
    let out = world.path("out");
    let Entry::Miss(writer) = cache.entry(&key).unwrap() else {
        panic!("a cold key is a miss");
    };
    std::fs::write(writer.scratch_dir().unwrap().join("group"), "kept").unwrap();
    world.write("src/lib.rs", "after");
    world.write("out/summary", "of before, or of after");
    match writer.commit(&out) {
        Err(Error::InputChanged { path }) => assert_eq!(path, source),
        other => panic!("{other:?}"),
    }
    assert_eq!(world.state_of(&key), State::Absent);
    let Entry::Miss(writer) = cache.entry(&key).unwrap() else {
        panic!("nothing was committed");
    };
    assert_eq!(
        std::fs::read_to_string(writer.scratch_dir().unwrap().join("group")).unwrap(),
        "kept"
    );
}

#[test]
fn a_dropped_writer_frees_its_key_at_once_with_its_scratch_folder_and_a_commit_removes_the_folder()
{
    let world = World::new();
    let mut cache = world.cache();
    let key = cache
        .key("summary")
        .unwrap()
        .value("v", "1")
        .build()
        .unwrap();
    let scratch = {
        let Entry::Miss(writer) = cache.entry(&key).unwrap() else {
            panic!("a miss");
        };
        let scratch = writer.scratch_dir().unwrap();
        std::fs::write(scratch.join("group-0"), "done").unwrap();
        scratch
    };
    assert_eq!(world.state_of(&key), State::Absent);
    let Entry::Miss(writer) = cache.entry(&key).unwrap() else {
        panic!("a miss again");
    };
    assert_eq!(writer.scratch_dir().unwrap(), scratch);
    assert!(scratch.join("group-0").exists());
    let out = world.path("out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("given-up"), "budget spent").unwrap();
    writer.commit(&out).unwrap();
    assert!(!scratch.exists());
    assert_eq!(world.state_of(&key), State::Published);
    let Entry::Hit(hit) = cache.entry(&key).unwrap() else {
        panic!("a result that says it gave up is an entry like any other");
    };
    let copy = world.path("copy");
    assert_eq!(hit.copy_to(&copy).unwrap(), ["given-up"]);
}

#[test]
fn a_writer_that_ended_with_files_in_place_but_unpublished_leaves_a_miss_whose_files_are_gone() {
    let world = World::new();
    let mut cache = world.cache();
    let key = cache
        .key("summary")
        .unwrap()
        .value("v", "1")
        .build()
        .unwrap();
    let entries = cache::Entries::of(&world.path("state"));
    let held = entries
        .hold_writing(key.hex(), cache::Lock::Exclusive)
        .unwrap();
    let mut store = Store::open(
        &world.path("state").join(cache::STATE_DATABASE),
        Uuid::from_u128(1),
    )
    .unwrap();
    let gone = cache::Builder::Process(cache::ProcessWriter {
        pid: 1,
        token: String::from("gone"),
    });
    let mut change = store.change().unwrap();
    cache::change_entry(
        &mut change,
        key.hex(),
        cache::EntryChange::Claim { by: gone },
        "test",
        "",
        jiff::Timestamp::UNIX_EPOCH,
    )
    .unwrap();
    change.commit().unwrap();
    let half = entries.entry(key.hex()).join(cache::FILES_DIR);
    std::fs::create_dir_all(&half).unwrap();
    std::fs::write(half.join("half"), "of one run").unwrap();
    drop(held);
    let Entry::Miss(_writer) = cache.entry(&key).unwrap() else {
        panic!("a writer gone before publishing leaves a miss");
    };
    assert!(!entries.entry(key.hex()).exists());
}

fn claimed_by_a_gone_process(world: &World, key: &Key) {
    let mut store = Store::open(
        &world.path("state").join(cache::STATE_DATABASE),
        Uuid::from_u128(1),
    )
    .unwrap();
    let mut change = store.change().unwrap();
    cache::change_entry(
        &mut change,
        key.hex(),
        cache::EntryChange::Claim {
            by: cache::Builder::Process(cache::ProcessWriter {
                pid: 1,
                token: String::from("gone"),
            }),
        },
        "test",
        "",
        jiff::Timestamp::UNIX_EPOCH,
    )
    .unwrap();
    change.commit().unwrap();
}

#[test]
fn a_second_entry_on_a_key_being_written_blocks_until_the_writer_commits_and_its_hit_holds_the_entry_against_prune()
 {
    let world = World::new();
    let mut cache = world.cache();
    let key = cache
        .key("summary")
        .unwrap()
        .value("v", "1")
        .build()
        .unwrap();
    let Entry::Miss(writer) = cache.entry(&key).unwrap() else {
        panic!("a miss");
    };
    let state = world.path("state");
    let waiting_key = key.clone();
    let (asked, asking) = std::sync::mpsc::channel();
    let (checked, checking) = std::sync::mpsc::channel::<()>();
    let waiter = std::thread::spawn(move || {
        let mut other = Cache::open(&state).unwrap();
        assert!(other.try_claim(&waiting_key).unwrap().is_none());
        asked.send(()).unwrap();
        let Entry::Hit(hit) = other.entry(&waiting_key).unwrap() else {
            panic!("the entry its writer committed");
        };
        let entries = cache::Entries::of(&state);
        let pruner = entries
            .lock(waiting_key.hex(), cache::Lock::ExclusiveIfFree)
            .unwrap();
        checking.recv().unwrap();
        drop(hit);
        pruner.is_none()
    });
    asking.recv().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(
        !waiter.is_finished(),
        "the second entry waits for the writer"
    );
    let out = world.path("out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("summary"), "inferred").unwrap();
    writer.commit(&out).unwrap();
    checked.send(()).unwrap();
    assert!(
        waiter.join().unwrap(),
        "a hit got by waiting holds the entry's reading lock, which keeps prune out"
    );
}

#[test]
fn a_process_waiting_on_a_writer_that_died_without_committing_is_told_there_is_no_entry() {
    let world = World::new();
    let mut cache = world.cache();
    let key = cache
        .key("summary")
        .unwrap()
        .value("v", "1")
        .build()
        .unwrap();
    claimed_by_a_gone_process(&world, &key);
    assert!(cache.wait(key.hex()).unwrap().is_none());
    assert!(matches!(
        cache.wait("../../elsewhere"),
        Err(Error::NotAKey { .. })
    ));
}

#[test]
fn a_file_named_through_a_link_is_keyed_by_the_content_it_reaches() {
    let world = World::new();
    let cache = world.cache();
    let target = world.write("vendor/real/lib.rs", "one");
    let link = world.path("vendor/link");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let before = key_of(&cache, &link, "1.90", None);
    std::fs::write(&target, "two").unwrap();
    assert_ne!(before.hex(), key_of(&cache, &link, "1.90", None).hex());
    let folder_link = world.path("vendor/folder");
    std::os::unix::fs::symlink(world.path("vendor/real"), &folder_link).unwrap();
    let folder_before = key_of(&cache, &folder_link, "1.90", None);
    std::fs::write(&target, "three").unwrap();
    assert_ne!(
        folder_before.hex(),
        key_of(&cache, &folder_link, "1.90", None).hex()
    );
}

#[test]
fn the_bytes_a_key_hashes_are_fixed_so_a_change_to_them_is_a_new_encoding_tag() {
    let world = World::new();
    let cache = world.cache();
    let source = world.write("src/lib.rs", "fn main() {}");
    let dep = key_of(&cache, &world.write("dep/lib.rs", "dep"), "1.90", None);
    let run = world.write("folder/sub/run.sh", "#!/bin/sh");
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
    world.write("folder/notes", "plain");
    std::os::unix::fs::symlink("sub/run.sh", world.path("folder/link")).unwrap();
    let mut cache = cache;
    let copied = cache
        .key("copied")
        .unwrap()
        .value("v", "1")
        .build()
        .unwrap();
    let copy = world.path("copy");
    std::fs::create_dir_all(&copy).unwrap();
    cache
        .get_or_build(&copied, &copy, |_, out| {
            std::fs::write(out.join("made"), "copied").map_err(|_| Error::UnnamedKey)
        })
        .unwrap();
    let key = cache
        .key("summary")
        .unwrap()
        .file(&source)
        .value("toolchain", "1.90")
        .depends_on(&dep)
        .sees("/usr/bin/cc")
        .file(world.path("folder"))
        .depends_on_copy(&copy)
        .build()
        .unwrap();
    assert_eq!(cache::CACHE_KEY_ENCODING, "wf cache key 1");
    assert_eq!(
        key.hex(),
        "b21563323d9719e9cb37a0753c7a89fa3d97ee8dfd4d05ad1903f8357974a1ee"
    );
}

#[test]
fn a_copy_whose_marker_is_not_a_key_is_refused_and_a_copy_changed_before_commit_commits_nothing() {
    let world = World::new();
    let mut cache = world.cache();
    let stray = world.path("stray");
    std::fs::create_dir_all(&stray).unwrap();
    std::fs::write(stray.join(cache::COPIED_KEY_FILE), "../../../etc").unwrap();
    assert!(matches!(
        cache
            .key("summary")
            .unwrap()
            .depends_on_copy(&stray)
            .build(),
        Err(Error::NotAKey { .. })
    ));
    let dep = cache.key("dep").unwrap().value("v", "1").build().unwrap();
    let dep_out = world.path("dep");
    std::fs::create_dir_all(&dep_out).unwrap();
    cache
        .get_or_build(&dep, &dep_out, |_, out| {
            std::fs::write(out.join("made"), "dep").map_err(|_| Error::UnnamedKey)
        })
        .unwrap();
    let key = cache
        .key("summary")
        .unwrap()
        .depends_on_copy(&dep_out)
        .build()
        .unwrap();
    let Entry::Miss(writer) = cache.entry(&key).unwrap() else {
        panic!("a miss");
    };
    std::fs::write(dep_out.join("made"), "changed").unwrap();
    let out = world.path("out");
    std::fs::create_dir_all(&out).unwrap();
    assert!(matches!(
        writer.commit(&out),
        Err(Error::CopyChanged { .. })
    ));
    assert_eq!(world.state_of(&key), State::Absent);
    assert!(
        !cache::Entries::of(&world.path("state"))
            .assembling(key.hex())
            .exists()
    );
}

#[test]
fn a_hit_copied_over_an_older_copy_leaves_exactly_the_entry_and_a_folder_of_other_files_is_refused()
{
    let world = World::new();
    let mut cache = world.cache();
    let key = cache
        .key("summary")
        .unwrap()
        .value("v", "2")
        .build()
        .unwrap();
    let out = world.path("out");
    let got = cache
        .get_or_build(&key, &out, |_, out| {
            std::fs::write(out.join("summary"), "from version 2").map_err(|_| Error::UnnamedKey)
        })
        .unwrap();
    assert_eq!(got, Got::Built);
    std::fs::write(out.join("summary"), "an older copy").unwrap();
    std::fs::write(out.join("stale"), "left by an older entry").unwrap();
    let Entry::Hit(hit) = cache.entry(&key).unwrap() else {
        panic!("a hit");
    };
    assert_eq!(hit.copy_to(&out).unwrap(), ["summary"]);
    drop(hit);
    let mut held: Vec<String> = std::fs::read_dir(&out)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    held.sort();
    assert_eq!(held, [cache::COPIED_KEY_FILE, "summary"]);
    assert_eq!(
        std::fs::read_to_string(out.join("summary")).unwrap(),
        "from version 2"
    );
    let theirs = world.path("theirs");
    std::fs::create_dir_all(&theirs).unwrap();
    std::fs::write(theirs.join("notes"), "the caller's own").unwrap();
    let Entry::Hit(hit) = cache.entry(&key).unwrap() else {
        panic!("a hit");
    };
    assert!(matches!(
        hit.copy_to(&theirs),
        Err(Error::NotTheCachesFolder { .. })
    ));
    assert!(theirs.join("notes").exists());
}

#[test]
fn a_commit_that_fails_leaves_no_mark_on_a_folder_and_a_copy_cut_short_is_emptied_by_the_next() {
    let world = World::new();
    let mut cache = world.cache();
    let key = cache
        .key("summary")
        .unwrap()
        .value("v", "1")
        .build()
        .unwrap();
    let theirs = world.path("theirs");
    std::fs::create_dir_all(&theirs).unwrap();
    std::fs::write(theirs.join("notes"), "the caller's own").unwrap();
    let Entry::Miss(writer) = cache.entry(&key).unwrap() else {
        panic!("a miss");
    };
    let mut store = Store::open(
        &world.path("state").join(cache::STATE_DATABASE),
        Uuid::from_u128(1),
    )
    .unwrap();
    let builder = cache::entry_of(store.sql().unwrap(), key.hex())
        .unwrap()
        .unwrap()
        .builder
        .unwrap();
    let mut change = store.change().unwrap();
    cache::change_entry(
        &mut change,
        key.hex(),
        cache::EntryChange::BuilderLost { of: builder },
        "test",
        "",
        jiff::Timestamp::UNIX_EPOCH,
    )
    .unwrap();
    change.commit().unwrap();
    assert!(matches!(
        writer.commit(&theirs),
        Err(Error::NoLongerWriter { .. })
    ));
    assert!(!theirs.join(cache::COPIED_KEY_FILE).exists());
    let cut_short = world.path("cut-short");
    std::fs::create_dir_all(cut_short.join("half")).unwrap();
    std::fs::write(cut_short.join(cache::COPIED_KEY_FILE), key.hex()).unwrap();
    std::fs::write(cut_short.join("half").join("written"), "part").unwrap();
    let got = cache
        .get_or_build(&key, &cut_short, |_, out| {
            std::fs::write(out.join("summary"), "whole").map_err(|_| Error::UnnamedKey)
        })
        .unwrap();
    assert_eq!(got, Got::Built);
    assert!(!cut_short.join("half").exists());
    assert_eq!(
        std::fs::read_to_string(cut_short.join("summary")).unwrap(),
        "whole"
    );
}
