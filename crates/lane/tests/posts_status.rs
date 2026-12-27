#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use lane::{RunCheck, github_repository};
use support::git;

const REFUSED: &str = "gh: No commit found for SHA";

struct World {
    dir: tempfile::TempDir,
    checkout: PathBuf,
    remote: PathBuf,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let checkout = dir.path().join("checkout");
        let remote = dir.path().join("remote.git");
        git(dir.path(), &["init", "-q", "checkout"]);
        git(dir.path(), &["init", "-q", "--bare", "remote.git"]);
        git(
            &checkout,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git(
            &checkout,
            &["commit", "-q", "--allow-empty", "-m", "checked"],
        );
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        os::write_program(
            bin.join("gh"),
            format!(
                r#"#!/bin/sh
if [ "$2" = graphql ]; then
  if [ -f outage ]; then
    cat outage >&2
    exit 1
  fi
  cat permission 2>/dev/null || echo WRITE
  exit 0
fi
for word; do case "$word" in repos/*/statuses/*) commit=${{word##*/}} ;; esac; done
if ! git --git-dir='{remote}' cat-file -e "$commit^{{commit}}" 2>/dev/null; then
  echo '{REFUSED}' >&2
  exit 1
fi
printf '%s\n' "$@" >'{posted}'
"#,
                remote = remote.display(),
                posted = dir.path().join("posted").display(),
            ),
        )
        .unwrap();
        World {
            dir,
            checkout,
            remote,
        }
    }

    fn runs(&self, command: &[String]) -> Output {
        let path = std::env::var("PATH").unwrap();
        Command::new(&command[0])
            .args(&command[1..])
            .current_dir(&self.checkout)
            .env(
                "PATH",
                format!("{}:{path}", self.dir.path().join("bin").display()),
            )
            .output()
            .unwrap()
    }

    fn posted(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join("posted")).ok()
    }
}

fn origin_at(checkout: &Path, address: &str) {
    git(checkout, &["remote", "set-url", "origin", address]);
}

#[test]
fn the_commit_is_on_the_remote_before_its_status_is_posted() {
    let world = World::new();
    let head = git(&world.checkout, &["rev-parse", "HEAD"]);
    let posts = [
        "gh",
        "api",
        &format!("repos/fork/repo/statuses/{}", head.trim()),
    ]
    .map(String::from);
    let too_early = world.runs(&posts);
    assert!(
        !too_early.status.success() && String::from_utf8_lossy(&too_early.stderr).contains(REFUSED),
        "The fake must refuse a commit the remote lacks, as GitHub does: {too_early:?}"
    );
    let description = "it's $HOME, `id` and \"all\" passed";
    let check = RunCheck::posts_status("fork/repo", "my gate/$1", description);
    let ran = world.runs(&check.command);
    assert!(ran.status.success(), "{ran:?}");
    let head = head.trim();
    assert_eq!(
        world.posted().unwrap(),
        format!(
            "api\n--silent\n-X\nPOST\nrepos/fork/repo/statuses/{head}\n-f\nstate=success\n-f\ncontext=my gate/$1\n-f\ndescription={description}\n"
        )
    );
    assert_eq!(
        git(
            &world.remote,
            &["for-each-ref", "--format=%(objectname) %(refname)"]
        )
        .trim(),
        format!("{head} refs/wf-checked/{head}"),
        "Push under a ref of the check's own, and no branch"
    );
}

#[test]
fn nothing_is_posted_when_the_push_fails() {
    let world = World::new();
    origin_at(&world.checkout, "./missing");
    let check = RunCheck::posts_status("fork/repo", "gate", "passed");
    assert!(!world.runs(&check.command).status.success());
    assert_eq!(world.posted(), None);
}

#[test]
fn every_way_to_write_a_github_address_gives_the_same_repository() {
    let world = World::new();
    for address in [
        "git@github.com:fork/repo.git",
        "git@github.com:fork/repo",
        "ssh://git@github.com/fork/repo.git",
        "ssh://git@github.com/fork/repo",
        "https://github.com/fork/repo.git",
        "https://github.com/fork/repo",
        "https://github.com/fork/repo/",
    ] {
        origin_at(&world.checkout, address);
        assert_eq!(
            github_repository(&world.checkout).as_deref(),
            Ok("fork/repo"),
            "{address}"
        );
    }
}

#[test]
fn a_checkout_with_no_github_address_is_told_what_to_set() {
    let world = World::new();
    let refused = || {
        let why = github_repository(&world.checkout).unwrap_err();
        assert!(
            why.contains("Set origin to this checkout's GitHub SSH or HTTPS URL"),
            "{why}"
        );
        why
    };
    for address in [
        "file:///fork/repo",
        "https://user:made-up-token@git.example.test/fork/repo.git",
        "https://github.com.example.test/fork/repo",
        "https://github.com/owner",
        "https://github.com/owner/repo/other",
    ] {
        origin_at(&world.checkout, address);
        let why = refused();
        assert!(
            !why.contains("made-up-token"),
            "Keep an address's password out of the error: {why}"
        );
    }
    git(&world.checkout, &["remote", "remove", "origin"]);
    refused();
}

#[test]
fn a_failed_permission_lookup_fails_the_check_before_the_push_so_it_can_be_retried() {
    let world = World::new();
    let outage = "gh: Bad Gateway (HTTP 502)";
    std::fs::write(world.checkout.join("outage"), outage).unwrap();
    let check = RunCheck::posts_status("fork/repo", "gate", "passed");
    let ran = world.runs(&check.command);
    assert!(!ran.status.success(), "Let the gate retry gh: {ran:?}");
    assert!(
        String::from_utf8_lossy(&ran.stderr).contains(outage),
        "{ran:?}"
    );
    assert!(git(&world.remote, &["for-each-ref"]).is_empty());
    assert_eq!(world.posted(), None);
}

#[test]
fn a_reader_or_an_unknown_permission_skips_both_the_push_and_the_status() {
    let world = World::new();
    origin_at(&world.checkout, "./missing");
    let check = RunCheck::posts_status("fork/repo", "gate", "passed");
    for permission in ["READ", "TRIAGE", "unexpected", ""] {
        std::fs::write(world.checkout.join("permission"), permission).unwrap();
        let ran = world.runs(&check.command);
        assert!(ran.status.success(), "Skip before the push: {ran:?}");
        assert!(
            String::from_utf8_lossy(&ran.stderr).contains("Skipping commit status for fork/repo"),
            "{ran:?}"
        );
        assert_eq!(world.posted(), None);
    }
}
