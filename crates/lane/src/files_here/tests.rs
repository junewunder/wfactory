use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{
    files_as_they_stand, files_here, git_tree_of, hold_submodules, is_submodule, lists,
    submodules_of,
};
use crate::git::{AUTHOR, Git};

const GIT: Git = Git::limited_to(Duration::from_secs(60));
const SHA1_BYTES: usize = 20;
const SHA256_BYTES: usize = 32;

fn git(dir: &Path, args: &[&str]) -> String {
    let local = ["-c", "protocol.file.allow=always"];
    GIT.run(dir, &[&AUTHOR[..], &local, args].concat()).unwrap()
}

fn repository(dir: &Path, format: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let format = format!("--object-format={format}");
    git(dir, &["init", "-q", "-b", "main", &format]);
    std::fs::write(dir.join(".gitignore"), "ignored.txt\n").unwrap();
    std::fs::write(dir.join("tracked.txt"), "one\n").unwrap();
    assert!(GIT.commit_all(dir, "first").unwrap());
}

fn holds(outer: &Path, inner: &Path, at: &str) {
    let inner = inner.to_str().unwrap();
    git(outer, &["submodule", "--quiet", "add", inner, at]);
    assert!(GIT.commit_all(outer, "hold a submodule").unwrap());
}

struct Nested {
    _dir: tempfile::TempDir,
    outer: PathBuf,
}

impl Nested {
    fn new() -> Nested {
        let dir = tempfile::tempdir().unwrap();
        let [outer, lib, deep] = ["outer", "lib", "deep"].map(|name| dir.path().join(name));
        for repo in [&outer, &lib, &deep] {
            repository(repo, "sha1");
        }
        holds(&lib, &deep, "deep");
        holds(&outer, &lib, "my lib");
        let nested = Nested { _dir: dir, outer };
        nested.checks_out_all();
        nested
    }

    fn checks_out_all(&self) {
        let args = ["submodule", "--quiet", "update", "--init", "--recursive"];
        git(&self.outer, &args);
    }

    fn files(&self) -> String {
        files_as_they_stand(&self.outer, "test").unwrap()
    }

    fn committed(&self) -> String {
        git(&self.outer, &["rev-parse", "HEAD^{tree}"])
    }
}

#[test]
fn tracked_finder_files_change_the_check_tree_and_the_commit_together() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    repository(root, "sha1");
    std::fs::create_dir(root.join("fixtures")).unwrap();
    for name in ["fixtures/.DS_Store", "._tracked.txt"] {
        let file = root.join(name);
        std::fs::write(&file, "fixture").unwrap();
        git(root, &["add", "-f", name]);
        git(root, &["commit", "-q", "-m", "track fixture"]);
        let before = git(root, &["rev-parse", "HEAD^{tree}"]);
        std::fs::write(&file, "edited fixture").unwrap();
        let edited = files_as_they_stand(root, "test").unwrap();
        assert_ne!(edited, before, "count changes to tracked {name}");
        assert_eq!(git(root, &["write-tree"]), before);
        assert!(GIT.commit_all(root, "update fixture").unwrap());
        assert_eq!(git(root, &["rev-parse", "HEAD^{tree}"]), edited);
        std::fs::remove_file(&file).unwrap();
        assert_ne!(files_as_they_stand(root, "test").unwrap(), edited);
        assert!(GIT.commit_all(root, "remove fixture").unwrap());
    }
}

#[test]
fn finder_files_in_a_submodule_leave_it_clean_but_a_new_source_file_does_not() {
    let nested = Nested::new();
    let clean = nested.files();
    let lib = nested.outer.join("my lib");
    git(&lib, &["config", "core.excludesFile", "/dev/null"]);
    std::fs::write(lib.join(".DS_Store"), "view").unwrap();
    assert_eq!(nested.files(), clean);
    assert!(GIT.is_clean(&nested.outer).unwrap());
    std::fs::write(lib.join("new.txt"), "source").unwrap();
    assert_ne!(nested.files(), clean);
    assert!(!GIT.is_clean(&nested.outer).unwrap());
}

#[test]
fn changed_and_new_files_in_a_submodule_at_any_depth_count_until_they_are_undone() {
    let nested = Nested::new();
    let clean = nested.files();
    assert_eq!(git_tree_of(&clean), nested.committed());
    assert!(hold_submodules(&clean), "{clean}");
    let mut seen = vec![clean.clone()];
    for file in [
        "my lib/tracked.txt",
        "my lib/new.txt",
        "my lib/deep/tracked.txt",
        "my lib/deep/new.txt",
    ] {
        let path = nested.outer.join(file);
        let before = std::fs::read(&path).ok();
        for text in ["two\n", "three\n"] {
            std::fs::write(&path, text).unwrap();
            let files = nested.files();
            assert!(!seen.contains(&files), "{file} {text}: {files}");
            assert_eq!(files, nested.files());
            assert_eq!(
                files_here(&nested.outer, "test")
                    .unwrap()
                    .tree_naming_commits,
                nested.committed(),
                "{file} {text}"
            );
            seen.push(files);
        }
        match before {
            Some(before) => std::fs::write(&path, before).unwrap(),
            None => std::fs::remove_file(&path).unwrap(),
        }
        assert_eq!(nested.files(), clean, "{file} undone");
    }
    for ignored in ["my lib/ignored.txt", "my lib/deep/ignored.txt"] {
        std::fs::write(nested.outer.join(ignored), "built\n").unwrap();
        assert_eq!(nested.files(), clean, "{ignored}");
    }
    assert_eq!(git(&nested.outer, &["status", "--porcelain"]), "");
}

#[test]
fn an_edit_in_a_submodule_its_repository_tells_git_to_ignore_counts_too() {
    let nested = Nested::new();
    let clean = nested.files();
    git(&nested.outer, &["config", "submodule.my lib.ignore", "all"]);
    git(&nested.outer, &["config", "diff.ignoreSubmodules", "all"]);
    std::fs::write(nested.outer.join("my lib/tracked.txt"), "two\n").unwrap();
    assert_ne!(nested.files(), clean);
}

#[test]
fn a_submodule_that_is_not_checked_out_is_told_apart_and_leaves_the_git_tree_as_committed() {
    let nested = Nested::new();
    let clean = nested.files();
    let lib = nested.outer.join("my lib");
    git(&lib, &["submodule", "--quiet", "deinit", "-f", "deep"]);
    let without_deep = nested.files();
    git(
        &nested.outer,
        &["submodule", "--quiet", "deinit", "-f", "my lib"],
    );
    let without_lib = nested.files();
    let store = lib.join(".DS_Store");
    std::fs::write(&store, "view").unwrap();
    assert_eq!(nested.files(), without_lib);
    std::fs::remove_file(store).unwrap();
    for (files, missing) in [(&without_deep, "my lib/deep"), (&without_lib, "my lib")] {
        assert_ne!(files, &clean);
        assert_eq!(git_tree_of(files), nested.committed());
        assert!(
            submodules_of(files).not_checked_out.iter().eq([missing]),
            "{files}"
        );
    }
    nested.checks_out_all();
    assert_eq!(nested.files(), clean);
}

#[test]
fn a_submodule_that_cannot_be_read_leaves_the_files_unknown_and_no_index_behind() {
    let nested = Nested::new();
    let lib = nested.outer.join("my lib");
    let of_git = std::fs::read(lib.join(".git")).unwrap();
    let unread = |why: &str| {
        let files = files_as_they_stand(&nested.outer, "test");
        assert!(files.is_err(), "{why}: {files:?}");
        for held in std::fs::read_dir(nested.outer.join(".git")).unwrap() {
            let name = held.unwrap().file_name();
            assert!(
                !name.to_string_lossy().starts_with("wf-tree-"),
                "{why}: {name:?}"
            );
        }
    };
    std::fs::write(lib.join(".git"), "gitdir: ../gone\n").unwrap();
    unread("its repository is gone");
    std::fs::remove_file(lib.join(".git")).unwrap();
    unread("it holds files but no repository");
    std::fs::create_dir(lib.join(".git")).unwrap();
    unread("its repository is empty, and git would look in the one around it");
    std::fs::remove_dir(lib.join(".git")).unwrap();
    std::fs::write(lib.join(".git"), of_git).unwrap();
    assert_eq!(git_tree_of(&nested.files()), nested.committed());
}

#[test]
fn an_index_of_any_version_and_object_format_says_whether_it_lists_a_submodule() {
    for (format, object_id_bytes) in [("sha1", SHA1_BYTES), ("sha256", SHA256_BYTES)] {
        let dir = tempfile::tempdir().unwrap();
        let [outer, lib] = ["outer", "lib"].map(|name| dir.path().join(name));
        repository(&outer, format);
        repository(&lib, format);
        for length in 1..20 {
            std::fs::write(outer.join("n".repeat(length)), "").unwrap();
        }
        std::fs::create_dir(outer.join("a")).unwrap();
        std::fs::write(outer.join("a/57344 bytes"), vec![b'x'; 0xE000]).unwrap();
        std::fs::write(outer.join("a/not yet"), "").unwrap();
        assert!(GIT.commit_all(&outer, "names of every length").unwrap());
        let lists_a_submodule = || {
            let index = std::fs::read(outer.join(".git/index")).unwrap();
            lists(
                &index,
                object_id_bytes,
                &|name| std::fs::read(outer.join(".git").join(name)).ok(),
                is_submodule,
            )
        };
        let lists_alone = || {
            let index = std::fs::read(outer.join(".git/index")).unwrap();
            lists(&index, object_id_bytes, &|_| None, is_submodule)
        };
        let in_each_version = |expected: Option<bool>| {
            for version in ["2", "3", "4"] {
                git(&outer, &["update-index", "--index-version", version]);
                assert_eq!(lists_a_submodule(), expected, "{format} version {version}");
            }
        };
        in_each_version(Some(false));
        std::fs::write(outer.join("later.txt"), "").unwrap();
        git(&outer, &["add", "--intent-to-add", "later.txt"]);
        in_each_version(Some(false));
        git(&outer, &["update-index", "--split-index"]);
        assert_eq!(lists_a_submodule(), Some(false), "{format} split");
        assert_eq!(lists_alone(), None, "{format} without its shared index");
        git(&outer, &["update-index", "--no-split-index"]);
        assert_eq!(lists_a_submodule(), Some(false), "{format} whole again");
        git(&outer, &["add", "-A"]);
        holds(&outer, &lib, "zlib");
        in_each_version(Some(true));
        git(&outer, &["update-index", "--split-index"]);
        assert_eq!(
            lists_a_submodule(),
            Some(true),
            "{format} in the shared index"
        );
        assert_eq!(
            lists_alone(),
            None,
            "{format} only the shared index lists it"
        );
    }
    assert_eq!(lists(b"DIRC", SHA1_BYTES, &|_| None, is_submodule), None);
}
