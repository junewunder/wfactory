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

#[test]
fn a_second_entry_on_a_key_being_written_waits_for_the_writer_and_is_then_a_hit() {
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
    let waiter = std::thread::spawn(move || {
        let mut other = Cache::open(&state).unwrap();
        assert!(other.try_lock(&waiting_key).unwrap().is_none());
        matches!(other.entry(&waiting_key).unwrap(), Entry::Hit(_))
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    let out = world.path("out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(out.join("summary"), "inferred").unwrap();
    writer.commit(&out).unwrap();
    assert!(waiter.join().unwrap());
}
