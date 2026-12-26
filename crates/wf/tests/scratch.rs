#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;
use test_services::command_in_world;

struct World {
    dir: tempfile::TempDir,
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        let top = world.at("repo");
        std::fs::create_dir(&top).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["commit", "-q", "--allow-empty", "-m", "first"],
            &["worktree", "add", "-q", "-b", "topic", "../tree"],
        ] {
            let ran = Command::new("git")
                .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
                .args(args)
                .current_dir(&top)
                .output()
                .unwrap();
            assert!(ran.status.success(), "{ran:?}");
        }
        world
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(path)
    }

    fn wf(&self, session: &str, folder: &Path, args: &[&str]) -> Output {
        command_in_world(env!("CARGO_BIN_EXE_wf-without-guides"), self.dir.path())
            .args(args)
            .current_dir(folder)
            .env_remove("WF_STATE_DIR")
            .env_remove("WF_UNIT")
            .env("CLAUDE_CODE_SESSION_ID", session)
            .output()
            .unwrap()
    }

    fn folder(&self, session: &str, folder: &Path, args: &[&str]) -> PathBuf {
        let ran = self.wf(session, folder, args);
        assert!(ran.status.success(), "{ran:?}");
        let said = String::from_utf8(ran.stdout).unwrap();
        let path = PathBuf::from(said.strip_suffix('\n').unwrap());
        assert!(path.is_dir(), "{said:?}");
        path
    }
}

#[test]
fn sessions_of_one_checkout_share_a_folder_and_another_work_tree_has_its_own() {
    let world = World::new();
    let (repo, tree) = (world.at("repo"), world.at("tree"));
    std::fs::create_dir(repo.join("src")).unwrap();
    let shared = ["scratch", "shared", "notes"];
    let first = world.folder("s1", &repo, &shared);
    assert_eq!(world.folder("s2", &repo.join("src"), &shared), first);
    assert_ne!(world.folder("s1", &tree, &shared), first);
    let new = ["scratch", "new", "data"];
    let one = world.folder("s1", &tree, &new);
    assert_ne!(world.folder("s1", &tree, &new), one);
    for folder in [&first, &one] {
        assert!(folder.starts_with(repo.join(".wf")), "{folder:?}");
    }
    let lost = world.wf("s1", &one, &shared);
    let said = String::from_utf8(lost.stderr).unwrap();
    assert!(
        !lost.status.success() && said.contains("run it in the checkout"),
        "{said}"
    );

    let listed = world.wf("s3", &repo, &["--json", "scratch", "list"]);
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    let folders = listed["folders"].as_array().unwrap();
    assert_eq!(folders.len(), 4, "{listed}");
    let of_first = folders
        .iter()
        .find(|folder| folder["path"] == first.to_str().unwrap())
        .unwrap();
    assert_eq!(of_first["kind"], "shared");
    assert_eq!(of_first["checkout"], repo.to_str().unwrap());
    assert!(of_first["made_by"].as_str().unwrap().ends_with("s1"));
    assert!(of_first["last_use"].is_string());
    let human = world.wf("s3", &repo, &["scratch", "list"]).stdout;
    let human = String::from_utf8(human).unwrap();
    assert!(human.contains(one.to_str().unwrap()), "{human}");
}

#[test]
fn a_name_that_leads_out_of_its_place_is_refused_and_makes_nothing() {
    let world = World::new();
    let repo = world.at("repo");
    for name in [
        "a/b",
        "/a",
        "..",
        "a..b",
        ".a",
        "",
        "a\nb",
        &"a".repeat(101),
    ] {
        for kind in ["new", "shared"] {
            let refused = world.wf("s1", &repo, &["scratch", kind, name]);
            let said = String::from_utf8(refused.stderr).unwrap();
            assert!(
                !refused.status.success() && said.contains("does not name a scratch folder"),
                "{name:?}: {said}"
            );
        }
    }
    assert!(!repo.join(".wf/scratch").exists());
}
