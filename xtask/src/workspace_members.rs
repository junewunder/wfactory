use std::path::{Path, PathBuf};

use super::feature_lint::HOLDS_THE_FEATURES;
use super::test_run::build::Workspace;

const MEMBER_PARENTS: [&str; 2] = ["crates", "examples"];

fn member_directories(root: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = MEMBER_PARENTS
        .iter()
        .flat_map(|parent| std::fs::read_dir(root.join(parent)).unwrap())
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .map(|path| path.strip_prefix(root).unwrap().to_path_buf())
        .filter(|path| path != Path::new("examples/harness-files"))
        .collect();
    found.sort();
    found
}

fn without_manifest(root: &Path) -> Vec<String> {
    member_directories(root)
        .iter()
        .filter(|directory| !root.join(directory).join("Cargo.toml").is_file())
        .map(|directory| {
            format!(
                "{} holds no Cargo.toml: add its Cargo.toml or remove the stray directory",
                directory.display()
            )
        })
        .collect()
}

fn outside_workspace(root: &Path) -> Vec<String> {
    let workspace = Workspace::of(root).unwrap();
    member_directories(root)
        .iter()
        .filter(|directory| {
            let manifest = workspace.root.join(directory).join("Cargo.toml");
            !workspace.needs.contains_key(&manifest)
        })
        .map(|directory| {
            format!(
                "{} is not a workspace member: name it by a pattern in members under [workspace] in the root Cargo.toml",
                directory.display()
            )
        })
        .collect()
}

fn violations(root: &Path) -> Vec<String> {
    let missing = without_manifest(root);
    if missing.is_empty() {
        outside_workspace(root)
    } else {
        missing
    }
}

fn members_value(manifest: &str) -> &str {
    let (_, after) = manifest.split_once("\nmembers = [").unwrap();
    let (value, _) = after.split_once(']').unwrap();
    value
}

fn add_crate(root: &Path, directory: &str) {
    let name = directory.replace('/', "-");
    std::fs::create_dir_all(root.join(directory).join("src")).unwrap();
    std::fs::write(
        root.join(directory).join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
    )
    .unwrap();
    std::fs::write(root.join(directory).join("src/lib.rs"), "").unwrap();
}

fn throwaway_workspace(members: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("Cargo.toml"),
        format!("[workspace]\nresolver = \"3\"\nmembers = [{members}]\n"),
    )
    .unwrap();
    for directory in ["crates/first", "examples/first", "xtask"] {
        add_crate(root.path(), directory);
    }
    root
}

fn this_workspace_members() -> String {
    let root = super::workspace_root().unwrap();
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    members_value(&manifest).to_string()
}

#[test]
fn every_crate_and_example_except_the_harness_files_is_a_member() {
    let found = violations(&super::workspace_root().unwrap());
    assert!(found.is_empty(), "{}", found.join("\n"));
}

#[test]
fn the_reader_of_wf_toml_needs_no_other_crate_of_the_workspace() {
    let workspace = Workspace::of(&super::workspace_root().unwrap()).unwrap();
    let crates = workspace.root.join("crates");
    let holds_the_features = crates.join(HOLDS_THE_FEATURES).join("Cargo.toml");
    let refused: Vec<&PathBuf> = workspace.needs[&crates.join("harness-file/Cargo.toml")]
        .iter()
        .map(|needed| &needed.manifest)
        .filter(|manifest| **manifest != holds_the_features)
        .collect();
    assert!(
        refused.is_empty(),
        "crates/harness-file only turns text into values: move what needs another crate into the caller, and take the dependency out of its Cargo.toml: {refused:?}"
    );
}

#[test]
fn a_new_crate_directory_is_a_member_with_the_root_manifest_untouched() {
    let root = throwaway_workspace(&this_workspace_members());
    assert_eq!(violations(root.path()), Vec::<String>::new());
    add_crate(root.path(), "crates/added");
    add_crate(root.path(), "examples/added");
    assert_eq!(violations(root.path()), Vec::<String>::new());
}

#[test]
fn a_crate_missing_from_a_list_of_members_is_named() {
    let root = throwaway_workspace("\"crates/first\",\n\"examples/first\",\n\"xtask\"");
    assert_eq!(violations(root.path()), Vec::<String>::new());
    add_crate(root.path(), "crates/added");
    let found = violations(root.path());
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("crates/added is not a workspace member"),
        "{found:?}"
    );
}

#[test]
fn a_stray_directory_without_a_manifest_is_named() {
    let root = throwaway_workspace(&this_workspace_members());
    std::fs::create_dir_all(root.path().join("crates/stray/src")).unwrap();
    let found = violations(root.path());
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("crates/stray holds no Cargo.toml"),
        "{found:?}"
    );
}
