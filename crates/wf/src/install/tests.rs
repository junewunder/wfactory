use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

use super::{Found, Install, MCP_JSON, Written, a_worktrees_build};

fn gbaa() -> Install {
    Install::new("gbaa", "harness/Cargo.toml", "gbaa-factory").unwrap()
}

fn repo_with_manifest(dir: &Path) {
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::create_dir_all(dir.join("harness")).unwrap();
    std::fs::write(dir.join("harness/Cargo.toml"), "").unwrap();
}

#[test]
fn a_name_or_manifest_the_shim_cannot_carry_is_refused_naming_the_fix() {
    let absolute = Install::new("gbaa", "/home/x/harness/Cargo.toml", "gbaa").unwrap_err();
    assert!(absolute.to_string().contains("relative to the repo's top"));
    let climbs = Install::new("gbaa", "../gbaa/Cargo.toml", "gbaa").unwrap_err();
    assert!(climbs.to_string().contains("no '..'"));
    let not_cargo = Install::new("gbaa", "harness", "gbaa").unwrap_err();
    assert!(not_cargo.to_string().contains("Cargo.toml"));
    let spaced = Install::new("my factory", "Cargo.toml", "gbaa").unwrap_err();
    assert!(spaced.to_string().contains("Factory::new"));
}

#[test]
fn the_shim_runs_cargo_on_the_manifest_of_the_checkout_it_is_run_in() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("cargo"),
        "#!/bin/sh\nprintf '%s\\n' \"$@\" \"built from $WF_BUILT_FROM\"\n",
    )
    .unwrap();
    super::set_executable(&bin.join("cargo")).unwrap();
    let installed = gbaa().install_shim(&bin, None).unwrap();
    assert!(installed.changed);
    let checkout = dir.path().join("checkout");
    std::fs::create_dir_all(checkout.join("sub")).unwrap();
    repo_with_manifest(&checkout);
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let ran = Command::new(bin.join("gbaa"))
        .args(["lane", "--name", "a b"])
        .current_dir(checkout.join("sub"))
        .env("PATH", &path)
        .output()
        .unwrap();
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    let top = checkout.canonicalize().unwrap();
    assert_eq!(
        String::from_utf8(ran.stdout).unwrap(),
        format!(
            "run\n-q\n--release\n--manifest-path\n{}/harness/Cargo.toml\n--bin\ngbaa-factory\n--\nlane\n--name\na b\nbuilt from {}\n",
            top.display(),
            top.display()
        )
    );
}

#[test]
fn the_shim_outside_a_checkout_of_the_repo_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    gbaa().install_shim(&bin, None).unwrap();
    let other = dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&other)
        .status()
        .unwrap();
    assert!(status.success());
    let ran = Command::new(bin.join("gbaa"))
        .arg("status")
        .current_dir(&other)
        .output()
        .unwrap();
    assert!(!ran.status.success());
    let said = String::from_utf8(ran.stderr).unwrap();
    assert!(
        said.contains("run it inside a checkout of the factory's repo"),
        "{said}"
    );
    assert!(said.contains("has no harness/Cargo.toml"), "{said}");
}

#[test]
fn install_refuses_a_file_that_is_not_its_shim_and_rewrites_its_own() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("gbaa"), "#!/bin/sh\necho mine\n").unwrap();
    let refused = gbaa().install_shim(dir.path(), None).unwrap_err();
    assert!(
        refused.to_string().contains("is not gbaa's shim"),
        "{refused}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("gbaa")).unwrap(),
        "#!/bin/sh\necho mine\n"
    );
    std::fs::remove_file(dir.path().join("gbaa")).unwrap();
    assert!(gbaa().install_shim(dir.path(), None).unwrap().changed);
    let again = gbaa().install_shim(dir.path(), None).unwrap();
    assert!(!again.changed);
    let moved = Install::new("gbaa", "factory3/Cargo.toml", "gbaa-factory").unwrap();
    assert!(moved.install_shim(dir.path(), None).unwrap().changed);
    assert!(
        std::fs::read_to_string(dir.path().join("gbaa"))
            .unwrap()
            .contains("factory3/Cargo.toml")
    );
}

#[test]
fn install_says_when_its_directory_is_not_on_the_path() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = "/usr/bin:/bin";
    assert!(
        !gbaa()
            .install_shim(dir.path(), Some(elsewhere))
            .unwrap()
            .on_path
    );
    let with = format!("/usr/bin:{}", dir.path().display());
    assert!(
        gbaa()
            .install_shim(dir.path(), Some(&with))
            .unwrap()
            .on_path
    );
}

#[test]
fn mcp_install_writes_a_relative_entry_and_keeps_other_servers() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    std::fs::write(
        dir.path().join(MCP_JSON),
        r#"{"other": 1, "mcpServers": {"zed": {"command": "z"}, "wf": {"command": "just", "args": ["wf2", "mcp"]}}}"#,
    )
    .unwrap();
    assert_eq!(
        gbaa().mcp_json_drift(dir.path()).map(|drift| drift.found),
        Some(Found::Differs)
    );
    assert_eq!(
        gbaa().write_mcp_json(dir.path()).unwrap().done,
        Written::Updated
    );
    let text = std::fs::read_to_string(dir.path().join(MCP_JSON)).unwrap();
    assert!(!text.contains(&dir.path().display().to_string()));
    let file: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        file,
        json!({
            "other": 1,
            "mcpServers": {
                "zed": {"command": "z"},
                "wf": {"command": "cargo", "args": ["run", "-q", "--release", "--manifest-path", "harness/Cargo.toml", "--bin", "gbaa-factory", "--", "mcp"]}
            }
        })
    );
    assert!(text.find("\"other\"") < text.find("\"zed\""));
    assert!(text.find("\"zed\"") < text.find("\"wf\""));
    assert_eq!(gbaa().mcp_json_drift(dir.path()), None);
    assert_eq!(
        gbaa().write_mcp_json(dir.path()).unwrap().done,
        Written::Unchanged
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join(MCP_JSON)).unwrap(),
        text
    );
}

#[test]
fn mcp_install_makes_the_file_when_there_is_none() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    assert_eq!(
        gbaa().mcp_json_drift(dir.path()).map(|drift| drift.found),
        Some(Found::NoFile)
    );
    assert_eq!(
        gbaa().write_mcp_json(dir.path()).unwrap().done,
        Written::Added
    );
    assert_eq!(gbaa().mcp_json_drift(dir.path()), None);
}

#[test]
fn mcp_install_leaves_a_file_that_is_not_json() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    std::fs::write(dir.path().join(MCP_JSON), "{ nope").unwrap();
    let drift = gbaa().mcp_json_drift(dir.path()).unwrap();
    assert_eq!(drift.found, Found::NotJson);
    assert!(drift.line().contains("run `gbaa mcp --install`"));
    let refused = gbaa().write_mcp_json(dir.path()).unwrap_err();
    assert!(refused.to_string().contains("is not JSON"), "{refused}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join(MCP_JSON)).unwrap(),
        "{ nope"
    );
}

#[test]
fn outside_the_factorys_repo_nothing_is_reported_and_mcp_install_refuses() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(gbaa().mcp_json_drift(dir.path()), None);
    let refused = gbaa().write_mcp_json(dir.path()).unwrap_err();
    assert!(
        refused.to_string().contains("has no harness/Cargo.toml"),
        "{refused}"
    );
    assert!(!dir.path().join(MCP_JSON).exists());
}

#[test]
fn mcp_install_leaves_a_file_whose_servers_are_not_an_object() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    for held in ["[]", r#"{"mcpServers": []}"#] {
        std::fs::write(dir.path().join(MCP_JSON), held).unwrap();
        let refused = gbaa().write_mcp_json(dir.path()).unwrap_err();
        assert!(
            refused.to_string().contains("mcp --install leaves it"),
            "{refused}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join(MCP_JSON)).unwrap(),
            held
        );
    }
    assert!(!dir.path().join(".mcp.json.wf-install").exists());
}

#[test]
fn a_directory_on_the_path_by_another_spelling_counts_as_on_it() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, dir.path().join("link")).unwrap();
    let var = dir.path().join("link").display().to_string();
    assert!(gbaa().install_shim(&real, Some(&var)).unwrap().on_path);
}

#[test]
fn up_refuses_a_build_the_shim_made_in_a_worktree_wherever_its_target_directory_is_and_one_under_a_worktree_whatever_it_inherited()
 {
    let main = Path::new("/repo");
    let tree = Path::new("/trees/t1");
    let shared = Path::new("/home/x/.cache/target/release/gbaa-factory");
    let refused = a_worktrees_build(shared, Some(tree), Some(tree), main).unwrap();
    assert!(
        refused.contains("built from the checkout /trees/t1, not the main checkout /repo")
            && refused.contains("run up from the main checkout /repo"),
        "{refused}"
    );
    assert!(a_worktrees_build(shared, Some(tree), Some(main), main).is_some());
    assert_eq!(
        a_worktrees_build(shared, Some(main), Some(main), main),
        None
    );
    assert_eq!(
        a_worktrees_build(shared, Some(main), Some(tree), main),
        None
    );
    let inherited = a_worktrees_build(
        Path::new("/trees/t1/target/release/gbaa-factory"),
        Some(main),
        Some(tree),
        main,
    )
    .unwrap();
    assert!(
        inherited.contains("built from the checkout /trees/t1"),
        "{inherited}"
    );
}

#[test]
fn up_run_without_the_shim_refuses_a_build_under_a_worktree_but_not_from_main_or_elsewhere() {
    let main = Path::new("/repo");
    let tree = Path::new("/trees/t1");
    let refused = a_worktrees_build(
        Path::new("/trees/t1/target/release/gbaa-factory"),
        None,
        Some(tree),
        main,
    )
    .unwrap();
    assert!(
        refused.contains("run up from the main checkout /repo"),
        "{refused}"
    );
    assert_eq!(
        a_worktrees_build(
            Path::new("/repo/target/release/gbaa-factory"),
            None,
            Some(main),
            main
        ),
        None
    );
    assert_eq!(
        a_worktrees_build(
            Path::new("/home/x/.cargo/bin/gbaa-factory"),
            None,
            Some(tree),
            main
        ),
        None
    );
    assert_eq!(
        a_worktrees_build(Path::new("/trees/t1/target/gbaa"), None, None, main),
        None
    );
}

#[test]
fn mcp_install_writes_through_a_linked_mcp_json() {
    let dir = tempfile::tempdir().unwrap();
    repo_with_manifest(dir.path());
    let kept = dir.path().join("kept.json");
    std::fs::write(&kept, "{}").unwrap();
    std::os::unix::fs::symlink(&kept, dir.path().join(MCP_JSON)).unwrap();
    gbaa().write_mcp_json(dir.path()).unwrap();
    assert!(dir.path().join(MCP_JSON).is_symlink());
    assert!(
        std::fs::read_to_string(&kept)
            .unwrap()
            .contains("gbaa-factory")
    );
}
