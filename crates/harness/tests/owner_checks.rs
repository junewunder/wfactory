#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use support::{World, git};
use wf::{Value, json};

const LINT: &str = "xtask_lint";
const FULL: &str = "xtask_check";
const PROSE: [&str; 7] = [
    "AGENTS.md",
    "CLAUDE.md",
    "LICENSE",
    "docs/images/lane-dark.svg",
    "docs/images/lane-light.svg",
    "docs/images/parts-dark.svg",
    "docs/images/parts-light.svg",
];

fn world() -> World {
    let world = World::new();
    let path = std::env::var("PATH").unwrap();
    world.installs("cargo", &format!("PATH='{path}' exec cargo \"$@\""));
    store::Store::open(&world.at("state/state.db"), uuid::Uuid::from_u128(1)).unwrap();
    world
}

fn writes(world: &World, file: &str, text: &str) {
    let path = world.repo().join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn writes_package(world: &World, folder: &str, more: &str) {
    let name = folder.rsplit('/').next().unwrap();
    let manifest = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n{more}");
    writes(world, &format!("{folder}/Cargo.toml"), &manifest);
    writes(world, &format!("{folder}/src/lib.rs"), "");
}

fn with_a_workspace() -> World {
    let world = world();
    writes(
        &world,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\", \"plugins/*\", \"xtask\"]\nresolver = \"3\"\n",
    );
    writes_package(&world, "crates/lane", "");
    writes_package(
        &world,
        "crates/wf",
        "[dependencies]\nlane = { path = \"../lane\" }\n",
    );
    writes_package(&world, "crates/apart", "");
    writes_package(&world, "plugins/greeter", "");
    writes_package(&world, "xtask", "");
    writes(&world, "docs/decisions.md", "One.\n");
    let repo = world.repo();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "a workspace"]);
    git(&repo, &["push", "-q", "origin", "main"]);
    git(&repo, &["checkout", "-q", "-b", "work"]);
    world
}

fn told_by_the_tool_server(world: &World) -> Vec<String> {
    let asked = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": "needed_checks", "arguments": {}},
    });
    let output = support::told_each(world.usual(&["mcp"]), &[asked]);
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap();
    let said = answer["result"]["content"][0]["text"].as_str().unwrap();
    assert!(!said.contains("could not be told apart"), "{said}");
    said.lines()
        .filter_map(|line| line.strip_prefix("- ")?.split_once(", called for by "))
        .map(|(check, _)| check.to_owned())
        .collect()
}

fn called_for_by_a_change_to(world: &World, file: &str) -> Vec<String> {
    let repo = world.repo();
    let before = std::fs::read_to_string(repo.join(file)).unwrap_or_default();
    writes(world, file, &format!("{before}\n"));
    let called = told_by_the_tool_server(world);
    git(&repo, &["reset", "-q", "--hard"]);
    git(&repo, &["clean", "-qfd"]);
    called
}

#[test]
fn a_session_hears_which_of_the_three_checks_each_kind_of_file_calls_for() {
    let world = with_a_workspace();
    let of_lane = [LINT, "tests:lane", "tests:wf", FULL];
    for (file, called) in [
        ("docs/decisions.md", &[LINT][..]),
        ("AGENTS.md", &[LINT]),
        ("crates/lane/src/lib.rs", &of_lane),
        ("crates/lane/Cargo.toml", &of_lane),
        ("docs/harness.md", &[LINT, FULL]),
        ("docs/overseer.md", &[LINT, FULL]),
        ("README.md", &[LINT, FULL]),
        ("guides/greet.md", &[LINT, FULL]),
        ("xtask/src/lib.rs", &[LINT, "tests:xtask", FULL]),
        ("Cargo.toml", &[LINT, FULL]),
        ("Cargo.lock", &[LINT, FULL]),
        ("rust-toolchain.toml", &[LINT, FULL]),
        ("rust-toolchain", &[LINT, FULL]),
        (".cargo/config.toml", &[LINT, FULL]),
    ] {
        assert_eq!(called_for_by_a_change_to(&world, file), called, "{file}");
    }
}

fn needed(world: &World) -> Value {
    let needed = support::answers(world.usual(&["--json", "needed-checks"]));
    assert!(needed["packages_unread"].is_null(), "{needed}");
    needed
}

fn files_that_call_for<'n>(needed: &'n Value, check: &str) -> Vec<&'n str> {
    needed["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|needed| needed["check"] == check)
        .flat_map(|needed| needed["called_for_by"].as_array().unwrap())
        .map(|file| file.as_str().unwrap())
        .collect()
}

fn manifests(root: &Path) -> Vec<(String, String)> {
    let output = Command::new("cargo")
        .current_dir(root)
        .args(["metadata", "--no-deps", "--offline", "--format-version=1"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
    let root = Path::new(metadata["workspace_root"].as_str().unwrap());
    metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|package| {
            let manifest = Path::new(package["manifest_path"].as_str().unwrap());
            let manifest = manifest.strip_prefix(root).unwrap().display().to_string();
            (package["name"].as_str().unwrap().to_owned(), manifest)
        })
        .collect()
}

fn covered_by_too_few(needed: &Value, manifests: &[(String, String)]) -> Vec<String> {
    manifests
        .iter()
        .filter(|(name, manifest)| {
            [FULL, &format!("tests:{name}")]
                .iter()
                .any(|check| !files_that_call_for(needed, check).contains(&manifest.as_str()))
        })
        .map(|(_, manifest)| manifest.clone())
        .collect()
}

#[test]
fn a_crate_where_no_check_looks_is_found() {
    let world = with_a_workspace();
    writes_package(&world, "crates/added", "");
    writes_package(&world, "plugins/added-too", "");
    let added: Vec<(String, String)> = manifests(&world.repo())
        .into_iter()
        .filter(|(name, _)| name.starts_with("added"))
        .collect();
    assert_eq!(added.len(), 2, "{added:?}");
    assert_eq!(
        covered_by_too_few(&needed(&world), &added),
        ["plugins/added-too/Cargo.toml"]
    );
}

#[test]
fn this_factory_names_only_what_the_checkout_has() {
    let ran = support::wfactory(&this_repository())
        .arg("verify")
        .env_remove("HOME")
        .output()
        .unwrap();
    assert!(
        ran.status.success(),
        "correct the declarations that verify found: {ran:?}"
    );
}

fn this_repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

#[test]
fn every_crate_here_has_its_tests_called_for_and_every_file_but_prose_the_full_check() {
    let here = this_repository();
    let listed = git(&here, &["ls-files", "-z"]);
    let mut files: Vec<&str> = listed
        .split('\0')
        .filter(|file| here.join(file).is_file())
        .collect();
    files.sort_unstable();
    let world = world();
    for file in &files {
        let text = if file.ends_with("Cargo.toml") {
            std::fs::read_to_string(here.join(file)).unwrap()
        } else {
            String::new()
        };
        writes(&world, file, &text);
    }
    let needed = needed(&world);
    assert_eq!(files_that_call_for(&needed, LINT), files);
    let full = files_that_call_for(&needed, FULL);
    let prose: Vec<&str> = files
        .into_iter()
        .filter(|file| !full.contains(file))
        .collect();
    assert_eq!(
        prose, PROSE,
        "the full check is not called for by exactly these files: write any other file or folder in ALL_BUT_PROSE in crates/harness/src/owner_checks.rs, or here if it is prose that no test reads"
    );
    assert_eq!(
        covered_by_too_few(&needed, &manifests(&here)),
        [""; 0],
        "these crates lie where a check does not look: write their folder in PACKAGES and ALL_BUT_PROSE in crates/harness/src/owner_checks.rs"
    );
}
