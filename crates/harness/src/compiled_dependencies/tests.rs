use std::fs;
use std::io::ErrorKind;

use super::*;

const UNIT: &str = "target/debug/build/serde/1/out/libserde.rlib";
const COPIES: CopyFile = |from, to| fs::copy(from, to).map(drop);

fn writes(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn world() -> (tempfile::TempDir, Folder, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let folder = Folder::of(&dir.path().join("checkout"));
    let tree = dir.path().join("tree");
    fs::create_dir_all(&tree).unwrap();
    (dir, folder, tree)
}

fn ready(folder: &Folder, says: &str) {
    let made = folder.0.join("made");
    writes(&made, UNIT, says);
    writes(&made, "target/CACHEDIR.TAG", "tag");
    writes(&made, KEY, says);
    folder.replace(&made).unwrap();
}

fn assert_starts_empty(tree: &Path) {
    let left: Vec<_> = fs::read_dir(tree.join(TARGET))
        .into_iter()
        .flatten()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_new_tree_gets_a_copy_of_its_own_and_a_tree_that_was_built_in_keeps_what_it_has() {
    let (_dir, folder, tree) = world();
    ready(&folder, "first");
    assert_eq!(copied_into(&tree, &folder, COPIES).unwrap(), Given::Copied);
    let unit = tree.join(UNIT);
    assert_eq!(fs::read_to_string(&unit).unwrap(), "first");
    assert!(tree.join("target/CACHEDIR.TAG").exists());
    assert!(!tree.join(TARGET).join(ARRIVING).exists());

    fs::write(&unit, "built here").unwrap();
    assert_eq!(
        copied_into(&tree, &folder, COPIES).unwrap(),
        Given::HasItsOwn
    );
    assert_eq!(fs::read_to_string(&unit).unwrap(), "built here");
    let source = folder.ready().join(UNIT);
    assert_eq!(fs::read_to_string(source).unwrap(), "first");
}

#[test]
fn on_a_real_disk_a_tree_gets_every_file_or_none() {
    let beside_the_build = os::executable().unwrap();
    let dir = tempfile::tempdir_in(beside_the_build.parent().unwrap()).unwrap();
    let (folder, tree) = (Folder::of(dir.path()), dir.path().join("tree"));
    fs::create_dir_all(&tree).unwrap();
    ready(&folder, "first");
    let can = can_share_blocks(&folder).unwrap();
    give(
        &PrepareTree {
            checkout: dir.path(),
            tree: &tree,
            kept: dir.path(),
        },
        os::copy_sharing_blocks,
    );
    if can {
        assert_eq!(fs::read_to_string(tree.join(UNIT)).unwrap(), "first");
    } else {
        assert_starts_empty(&tree);
    }
}

#[test]
fn what_an_ended_copy_left_half_done_is_never_taken_for_a_build_folder() {
    let (_dir, folder, tree) = world();
    ready(&folder, "whole");
    writes(
        &tree,
        "target/arriving/debug/build/serde/1/out/libserde.rlib",
        "",
    );
    assert_eq!(copied_into(&tree, &folder, COPIES).unwrap(), Given::Copied);
    assert_eq!(fs::read_to_string(tree.join(UNIT)).unwrap(), "whole");
}

#[test]
fn a_tree_starts_empty_and_says_why_when_nothing_can_be_copied() {
    let (_dir, folder, tree) = world();
    let why = |copy_file: CopyFile| {
        let refused = copied_into(&tree, &folder, copy_file).unwrap_err();
        assert_starts_empty(&tree);
        format!("{refused:#}")
    };
    assert!(why(COPIES).contains("no compiled dependencies"));

    ready(&folder, "first");
    let cannot_share: CopyFile = |_, _| Err(ErrorKind::Unsupported.into());
    assert!(why(cannot_share).contains("sharing its blocks"));

    let replacing = folder.read_by_copies().unwrap();
    replacing.lock().unwrap();
    assert!(why(COPIES).contains("being replaced"));
    replacing.unlock().unwrap();
    assert_eq!(copied_into(&tree, &folder, COPIES).unwrap(), Given::Copied);
}

#[test]
fn a_new_folder_takes_the_place_of_the_old_one_so_output_of_old_commits_never_piles_up() {
    let (_dir, folder, _) = world();
    for says in ["first", "second"] {
        ready(&folder, says);
        assert_eq!(folder.key().as_deref(), Some(says));
    }
    let mut left: Vec<_> = fs::read_dir(&folder.0)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name())
        .collect();
    left.sort();
    assert_eq!(left, ["ready"]);
}

const LOCKED: &str = r#"
[[package]]
name = "toy"
version = "0.1.0"
dependencies = ["serde"]

[[package]]
name = "serde"
version = "1.0.1"
source = "registry"
"#;
const DECLARED: &str = r#"
[workspace]
members = ["toy"]
[workspace.dependencies]
serde = { version = "1", features = ["derive"] }
toy = { path = "toy" }
[profile.dev]
debug = false
"#;

#[test]
fn only_what_changes_a_dependency_has_them_compiled_again() {
    let key = |lock: &str, manifest: &str, toolchain: &str| {
        key_of(lock, manifest, &["", "", toolchain]).unwrap()
    };
    let first = key(LOCKED, DECLARED, "1.100");
    let of_the_workspace = [
        key(&LOCKED.replace("\"0.1.0\"", "\"0.2.0\""), DECLARED, "1.100"),
        key(
            LOCKED,
            &DECLARED.replace("[\"toy\"]", "[\"toy\", \"more\"]"),
            "1.100",
        ),
        key(LOCKED, &DECLARED.replace("toy = {", "more = {"), "1.100"),
    ];
    for same in of_the_workspace {
        assert_eq!(same, first);
    }
    let of_a_dependency = [
        key(&LOCKED.replace("1.0.1", "1.0.2"), DECLARED, "1.100"),
        key(LOCKED, &DECLARED.replace("derive", "rc"), "1.100"),
        key(LOCKED, &DECLARED.replace("false", "true"), "1.100"),
        key(LOCKED, DECLARED, "1.101"),
    ];
    for other in of_a_dependency {
        assert_ne!(other, first);
    }
}

#[test]
fn nothing_compiled_from_a_package_of_the_workspace_is_kept() {
    let (dir, _, _) = world();
    let [built, made] = ["built", "made"].map(|name| dir.path().join(name));
    writes(&built, "CACHEDIR.TAG", "tag");
    writes(&built, "debug/toy", "program");
    for package in ["toy", "serde"] {
        writes(&built, &format!("debug/build/{package}/1/out/x"), "");
    }
    keep_dependencies(&built, &made, LOCKED).unwrap();
    assert!(made.join("debug/build/serde/1/out/x").exists());
    assert!(!made.join("debug/build/toy").exists());
    assert!(!made.join("debug/toy").exists());
}

#[test]
fn every_file_the_dependencies_are_read_from_is_in_this_repository() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in [LOCK, MANIFEST, CARGO_CONFIG, PINS_THE_FEATURES] {
        assert!(
            root.join(file).is_file(),
            "{file} moved, and no dependencies are compiled for new work trees without it: correct it in crates/harness/src/compiled_dependencies.rs"
        );
    }
}
