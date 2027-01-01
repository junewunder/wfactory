use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json;
use test_services::MadeOnce;

use super::{
    CRATES_RELEASE, Client, FINDS_NO_STATE, HAS_HOOKS, Launched, OPENS, RELEASE, RUNS_COPY,
    a_worktrees_build, gbaa, git_in,
};

const FORK: &str = "https://github.com/somebody/gbaa.git";
const IN_THE_TREE: &str = "../tree/target/release/gbaa-factory";

impl Launched {
    fn of_a_project_with_a_pull_request(changes: &str) -> Launched {
        static OF_THE_HARNESS: MadeOnce = MadeOnce::new();
        static OF_THE_NOTES: MadeOnce = MadeOnce::new();
        let once = match changes {
            "harness/Cargo.toml" => &OF_THE_HARNESS,
            "notes.md" => &OF_THE_NOTES,
            other => panic!("no pull request that changes {other} is kept: give it one here"),
        };
        Launched::made_once(once, |main| {
            let made = Launched::makes_a_pull_request(changes);
            let dir = main.parent().unwrap();
            std::fs::remove_dir(main).unwrap();
            std::fs::rename(made.main(), main).unwrap();
            let project = dir.join("project.git");
            std::fs::rename(made.dir.path().join("project.git"), &project).unwrap();
            let project = project.to_str().unwrap();
            git_in(main, &["remote", "set-url", "origin", project]);
        })
    }

    fn makes_a_pull_request(changes: &str) -> Launched {
        let launched = Launched::new();
        let project = launched.dir.path().join("project.git");
        launched.git(&["branch", "-M", "main"]);
        launched.git(&["init", "-q", "--bare", project.to_str().unwrap()]);
        launched.git(&["remote", "add", "origin", project.to_str().unwrap()]);
        launched.git(&["push", "-q", "-u", "origin", "main"]);
        launched.git(&["checkout", "-q", "-b", "fork"]);
        launched.pushes_to_the_pull_request(changes);
        launched.git(&["checkout", "-q", "main"]);
        launched.git(&["branch", "-q", "-D", "fork"]);
        launched
    }

    fn pushes_to_the_pull_request(&self, changes: &str) {
        std::fs::write(self.main().join(changes), "# theirs\n").unwrap();
        self.git(&["add", "-f", changes]);
        self.git(&["commit", "-q", "-m", "theirs"]);
        self.git(&["push", "-q", "-f", "origin", "HEAD:refs/pull/123/head"]);
    }

    fn checks_the_pull_request_out(&self) {
        self.fetches_the_pull_request();
        self.git(&["checkout", "-q", "theirs"]);
    }

    fn fetches_the_pull_request(&self) {
        self.git(&["fetch", "-q", "origin", "+refs/pull/123/head:theirs"]);
        self.git(&["config", "branch.theirs.remote", FORK]);
        self.git(&["config", "branch.theirs.merge", "refs/heads/patch"]);
    }

    fn a_tree_of_the_pull_request(&self) -> PathBuf {
        self.fetches_the_pull_request();
        self.git(&["worktree", "add", "-q", "../tree", "theirs"]);
        self.dir.path().join("tree")
    }

    fn fetches_a_fork_as(&self, name: &str) {
        let fork = self.dir.path().join(format!("{name}.git"));
        let fork = fork.to_str().unwrap();
        self.git(&["init", "-q", "--bare", fork]);
        self.git(&["remote", "add", name, fork]);
        self.git(&["fetch", "-q", "origin", "refs/pull/123/head"]);
        self.git(&["push", "-q", name, "FETCH_HEAD:refs/heads/feature"]);
        self.git(&["fetch", "-q", name]);
    }

    fn path(&self) -> String {
        format!(
            "{}:{}",
            self.dir.path().join("bin").display(),
            std::env::var("PATH").unwrap()
        )
    }

    pub(super) fn types(&self, checkout: &Path, args: &[&str]) -> (bool, String, String) {
        let bin = self.dir.path().join("bin");
        gbaa().install_shim(&bin, None).unwrap();
        self.set("may-end");
        let ran = Command::new(bin.join("gbaa"))
            .args(args)
            .current_dir(checkout)
            .env("PATH", self.path())
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        (
            ran.status.success(),
            String::from_utf8(ran.stdout).unwrap(),
            String::from_utf8(ran.stderr).unwrap(),
        )
    }

    fn what_a_session_is_told(&self, checkout: &Path) -> String {
        let mut client = Client::of(self.launch(checkout));
        let told = client.initialize()["instructions"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            client.ask(1, "tools/list", json!({})),
            json!({"tools": []}),
            "{told}"
        );
        client.closes();
        told
    }

    fn a_command_starts_nothing_in(&self, checkout: &Path, holds: &str) -> String {
        let (ran, said, why) = self.types(checkout, &["status"]);
        assert!(!ran, "{said}");
        assert_eq!(said, "");
        assert!(why.contains(holds), "{holds}: {why}");
        assert_eq!(self.cargo_ran(), Vec::<String>::new());
        why
    }

    fn starts_nothing_in(&self, checkout: &Path, holds: &str) {
        let why = self.a_command_starts_nothing_in(checkout, holds);
        let told = self.what_a_session_is_told(checkout);
        for reason in [&why, &told] {
            assert!(reason.contains(holds), "{holds}: {reason}");
            assert!(
                reason.contains("neither built nor started"),
                "{holds}: {reason}"
            );
            assert!(reason.contains("on purpose"), "{holds}: {reason}");
        }
        assert_eq!(self.hooked(checkout, checkout, None), "");
        assert_eq!(self.cargo_ran(), Vec::<String>::new());
    }

    fn works_as_the_projects_own(&self, checkout: &Path, case: &str) {
        let before = self.cargo_ran().len();
        let (ran, _, why) = self.types(checkout, &["status"]);
        assert!(ran, "{case}: {why}");
        assert_eq!(self.cargo_ran().len(), before + 2, "{case}");
    }
}

#[test]
fn on_a_forks_branch_nothing_of_that_checkout_is_built_or_started() {
    for changes in ["harness/Cargo.toml", "notes.md"] {
        let launched = Launched::of_a_project_with_a_pull_request(changes);
        launched.checks_the_pull_request_out();
        launched.built(RELEASE, HAS_HOOKS, 0);
        launched.built(CRATES_RELEASE, HAS_HOOKS, 0);
        launched.starts_nothing_in(
            &launched.main(),
            &format!("holds pull request 123, from {FORK}"),
        );
    }
}

#[test]
fn a_branch_that_follows_a_pull_requests_ref_is_a_strangers_though_its_remote_is_the_project() {
    let launched = Launched::of_a_project_with_a_pull_request("notes.md");
    launched.checks_the_pull_request_out();
    launched.built(RELEASE, HAS_HOOKS, 0);
    launched.git(&["config", "branch.theirs.remote", "origin"]);
    launched.git(&["config", "branch.theirs.merge", "refs/pull/123/head"]);
    launched.starts_nothing_in(&launched.main(), "holds pull request 123");
}

#[test]
fn a_forks_work_tree_gets_the_main_checkouts_build_and_never_its_own() {
    let launched = Launched::of_a_project_with_a_pull_request("harness/Cargo.toml");
    let tree = launched.a_tree_of_the_pull_request();
    launched.built(IN_THE_TREE, HAS_HOOKS, 0);
    launched.starts_nothing_in(&tree, "pull request 123");

    launched.built(RELEASE, OPENS, 9);
    let (_, said, why) = launched.types(&tree, &["say", "a b"]);
    assert_eq!(said, format!("{RELEASE} say a b heard \n"), "{why}");
    assert_eq!(
        launched.starts(&tree),
        (format!("{RELEASE} mcp heard hello\n"), String::new())
    );
    assert_eq!(launched.cargo_ran(), Vec::<String>::new());
    let state = launched.main().join(".wf");
    assert_eq!(
        gbaa().builds_in_the_launchers_order(Some(&tree), Some(&launched.main()), &state),
        [launched.main().join(RELEASE)]
    );
    launched.built(RELEASE, HAS_HOOKS, 9);
    assert_eq!(
        launched.hooked(&tree, &tree, None),
        format!("{RELEASE} hook claude-code heard hello\n")
    );
}

#[test]
fn the_shim_in_a_forks_work_tree_runs_the_main_checkouts_build_with_no_state_yet() {
    let launched = Launched::of_a_project_with_a_pull_request("harness/Cargo.toml");
    let tree = launched.a_tree_of_the_pull_request();
    launched.built(RELEASE, FINDS_NO_STATE, 0);
    let (_, said, why) = launched.types(&tree, &["say", "a b"]);
    assert_eq!(said, format!("{RELEASE} say a b heard \n"), "{why}");
}

#[test]
fn a_runs_copy_serves_a_forks_branch_unless_the_branch_brought_it() {
    let launched = Launched::of_a_project_with_a_pull_request("notes.md");
    launched.checks_the_pull_request_out();
    launched.built(RELEASE, OPENS, 0);
    launched.built(RUNS_COPY, OPENS, 5);
    let main = launched.main();
    let listed = || {
        gbaa().builds_in_the_launchers_order(Some(&main), Some(&main), &launched.main().join(".wf"))
    };
    assert_eq!(
        launched.starts(&main).0,
        format!("{RUNS_COPY} mcp heard hello\n")
    );
    assert_eq!(listed(), [main.join(RUNS_COPY)]);

    launched.git(&["add", "-f", RUNS_COPY]);
    launched.git(&["commit", "-q", "-m", "a copy of theirs"]);
    launched.starts_nothing_in(&main, "pull request 123");
    assert_eq!(listed(), Vec::<PathBuf>::new());
}

#[test]
fn a_work_tree_of_the_project_starts_nothing_of_a_main_checkout_on_a_forks_branch() {
    let launched = Launched::of_a_project_with_a_pull_request("harness/Cargo.toml");
    launched.git(&["worktree", "add", "-q", "-b", "own", "../tree"]);
    launched.checks_the_pull_request_out();
    launched.built(RELEASE, HAS_HOOKS, 0);
    let tree = launched.dir.path().join("tree");
    assert_eq!(launched.hooked(&tree, &tree, None), "");
    launched.built(IN_THE_TREE, HAS_HOOKS, 9);
    assert_eq!(
        launched.hooked(&tree, &tree, None),
        format!("{IN_THE_TREE} hook claude-code heard hello\n")
    );
}

#[test]
fn a_detached_commit_is_the_projects_only_when_a_branch_of_the_project_holds_it() {
    let launched = Launched::of_a_project_with_a_pull_request("harness/Cargo.toml");
    let main = launched.main();
    launched.built(RELEASE, HAS_HOOKS, 0);
    launched.git(&["fetch", "-q", "origin", "refs/pull/123/head"]);
    launched.git(&["checkout", "-q", "--detach", "FETCH_HEAD"]);
    launched.starts_nothing_in(&main, "holds pull request 123");

    launched.fetches_the_pull_request();
    launched.git(&["fetch", "-q", "origin", "main"]);
    launched.a_command_starts_nothing_in(&main, "which no branch of the project holds");

    launched.git(&[
        "fetch",
        "-q",
        "origin",
        "+refs/pull/123/head:refs/remotes/pull/123/merge",
    ]);
    launched.git(&[
        "config",
        "--add",
        "remote.origin.fetch",
        "+refs/pull/*/head:refs/remotes/origin/pr/*",
    ]);
    launched.git(&["fetch", "-q", "origin"]);
    launched.a_command_starts_nothing_in(&main, "pull request 123");

    launched.git(&["push", "-q", "origin", "HEAD:refs/heads/deep/taken-up"]);
    launched.git(&["fetch", "-q", "origin"]);
    launched.works_as_the_projects_own(&main, "a remote branch holds it");
}

#[test]
fn a_branch_of_a_fork_that_is_a_named_remote_is_a_strangers() {
    let launched = Launched::of_a_project_with_a_pull_request("harness/Cargo.toml");
    let main = launched.main();
    launched.built(RELEASE, HAS_HOOKS, 0);
    launched.fetches_a_fork_as("alice");
    launched.git(&["checkout", "-q", "--track", "alice/feature"]);
    launched.starts_nothing_in(
        &main,
        "holds the branch feature of the remote alice (the project's is origin)",
    );

    launched.git(&["checkout", "-q", "--detach", "alice/feature"]);
    launched.a_command_starts_nothing_in(&main, "which no branch of the project holds");
    launched.git(&["branch", "-q", "-D", "feature"]);
    launched.a_command_starts_nothing_in(&main, "which no branch of the project holds");

    launched.git(&["push", "-q", "origin", "HEAD:refs/heads/taken-up"]);
    launched.git(&["fetch", "-q", "origin"]);
    launched.works_as_the_projects_own(&main, "the project's remote holds it too");
}

#[test]
fn a_second_name_for_the_projects_address_is_the_projects() {
    let launched = Launched::of_a_project_with_a_pull_request("notes.md");
    let main = launched.main();
    let project = launched.dir.path().join("project.git");
    launched.git(&["checkout", "-q", "-b", "ours"]);
    std::fs::write(main.join("ours.md"), "ours\n").unwrap();
    launched.git(&["add", "ours.md"]);
    launched.git(&["commit", "-q", "-m", "ours"]);
    launched.git(&["remote", "add", "again", project.to_str().unwrap()]);
    launched.git(&["push", "-q", "-u", "again", "ours"]);
    launched.works_as_the_projects_own(&main, "a branch on the second name");
    launched.git(&["checkout", "-q", "--detach", "again/ours"]);
    launched.git(&["branch", "-q", "-D", "ours"]);
    launched.git(&["update-ref", "-d", "refs/remotes/origin/ours"]);
    launched.works_as_the_projects_own(&main, "a detached commit on the second name");
}

#[test]
fn a_factory_on_another_remote_counts_that_one_as_the_projects() {
    let launched = Launched::of_a_project_with_a_pull_request("notes.md");
    let main = launched.main();
    launched.fetches_a_fork_as("upstream");
    let mut on_upstream = gbaa();
    on_upstream.remote = String::from("upstream");
    launched.git(&["checkout", "-q", "--track", "upstream/feature"]);
    assert_eq!(on_upstream.strangers(&main), None);
    assert!(gbaa().strangers(&main).is_some());
    launched.git(&["checkout", "-q", "main"]);
    assert!(on_upstream.strangers(&main).is_some());
    assert_eq!(gbaa().strangers(&main), None);
}

#[test]
fn a_remote_named_as_holding_the_projects_code_too_is_trusted_and_no_other_is() {
    let launched = Launched::of_a_project_with_a_pull_request("notes.md");
    let main = launched.main();
    launched.fetches_a_fork_as("alice");
    let mut lands_elsewhere = gbaa();
    lands_elsewhere.remote = String::from("edits");
    let trusts = |remotes: &[&str]| {
        let mut install = lands_elsewhere.clone();
        install.code_also_on = remotes.iter().map(|one| (*one).to_owned()).collect();
        install
    };
    let both = trusts(&["attic", "origin"]);
    assert!(lands_elsewhere.strangers(&main).is_some());
    assert!(trusts(&["attic"]).strangers(&main).is_some());
    assert_eq!(both.strangers(&main), None);
    launched.git(&["checkout", "-q", "--detach", "origin/main"]);
    assert_eq!(both.strangers(&main), None);

    launched.git(&["checkout", "-q", "--track", "alice/feature"]);
    assert!(both.strangers(&main).is_some());
    launched.git(&["checkout", "-q", "main"]);
    launched.checks_the_pull_request_out();
    assert!(both.strangers(&main).is_some());
    assert!(!gbaa().launcher().contains("for its in"));
}

#[test]
fn the_projects_own_branches_and_local_ones_run_their_own_harness() {
    let launched = Launched::of_a_project_with_a_pull_request("harness/Cargo.toml");
    let main = launched.main();
    launched.works_as_the_projects_own(&main, "the default branch");
    launched.git(&["checkout", "-q", "-b", "local"]);
    std::fs::write(main.join("harness/Cargo.toml"), "# ours\n").unwrap();
    launched.git(&["commit", "-qam", "ours"]);
    launched.works_as_the_projects_own(&main, "a local branch");
    launched.git(&["push", "-q", "-u", "origin", "local"]);
    launched.works_as_the_projects_own(&main, "a pushed branch");
    launched.git(&["checkout", "-q", "-b", "on-top", "--track", "local"]);
    launched.works_as_the_projects_own(&main, "a branch that follows a local one");
    launched.git(&["checkout", "-q", "--detach", "main"]);
    launched.works_as_the_projects_own(&main, "a detached commit of main's");
    launched.git(&["worktree", "add", "-q", "-b", "tree", "../tree"]);
    launched.works_as_the_projects_own(&launched.dir.path().join("tree"), "a work tree");
}

#[test]
fn the_command_that_runs_a_forks_harness_on_purpose_does_so_once() {
    let launched = Launched::of_a_project_with_a_pull_request("harness/Cargo.toml");
    launched.checks_the_pull_request_out();
    let main = launched.main();
    os::write_program(
        launched.dir.path().join("bin/cargo"),
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >>'{0}/cargo-ran'\n\
             while [ $# -gt 0 ] && [ \"$1\" != --target-dir ]; do shift; done\n\
             [ $# -gt 0 ] || exit 0\n\
             mkdir -p \"$2/release\" && cp '{0}/server' \"$2/release/gbaa-factory\"\n",
            launched.dir.path().display()
        ),
    )
    .unwrap();
    let refused = || {
        let (ran, _, why) = launched.types(&main, &["say", "it's a b"]);
        assert!(!ran);
        why
    };
    let why = refused();
    let command = &why[why.find("cargo run").unwrap()..];
    assert_eq!(launched.cargo_ran(), Vec::<String>::new());
    let ran = Command::new("sh")
        .args(["-c", command])
        .current_dir(&main)
        .env("PATH", launched.path())
        .status()
        .unwrap();
    assert!(ran.success(), "{command}");
    let passed = std::fs::read_to_string(launched.dir.path().join("cargo-ran")).unwrap();
    assert!(passed.ends_with("\n--\nsay\nit's a b\n"), "{passed}");
    let built = main.join(".git/wf-build/on-purpose/release/gbaa-factory");
    assert!(built.exists());
    let not_for_lanes = a_worktrees_build(&built, None, Some(&main), &main).unwrap();
    assert!(not_for_lanes.contains("on purpose"), "{not_for_lanes}");

    refused();
    launched.pushes_to_the_pull_request("harness/Cargo.toml.new");
    refused();
    launched.what_a_session_is_told(&main);
    assert_eq!(
        std::fs::read_to_string(launched.dir.path().join("cargo-ran")).unwrap(),
        passed
    );
}

#[test]
fn a_checkout_git_cannot_read_starts_nothing() {
    let launched = Launched::new();
    launched.built(RELEASE, HAS_HOOKS, 0);
    launched.built(RUNS_COPY, HAS_HOOKS, 0);
    let main = launched.main();
    assert_ne!(launched.hooked(&main, &main, None), "");
    let config = std::fs::read_to_string(main.join(".git/config")).unwrap();
    std::fs::write(main.join(".git/config"), "[nonsense\n").unwrap();
    assert!(!launched.types(&main, &["status"]).0);
    assert_eq!(launched.hooked(&main, &main, None), "");
    let ran = Command::new("sh")
        .arg(main.join("harness/mcp.sh"))
        .env("PATH", launched.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(ran.stdout).unwrap(), "");
    assert_eq!(launched.cargo_ran(), Vec::<String>::new());

    std::fs::write(main.join(".git/config"), config).unwrap();
    let inside = main.join("unpacked");
    std::fs::create_dir_all(inside.join(".git")).unwrap();
    std::fs::create_dir_all(inside.join("harness")).unwrap();
    std::fs::copy(main.join("harness/hook.sh"), inside.join("harness/hook.sh")).unwrap();
    launched.built(&format!("unpacked/{RELEASE}"), HAS_HOOKS, 0);
    assert_eq!(
        launched.hooked(&inside, &inside, None),
        format!("{RELEASE} hook claude-code heard hello\n"),
        "a folder git passes over is not the checkout around it"
    );
}

#[test]
fn a_session_that_waits_for_a_build_gets_none_once_its_checkout_is_on_a_forks_branch() {
    let launched = Launched::of_a_project_with_a_pull_request("harness/Cargo.toml");
    launched.set("fails");
    launched.set("may-end");
    let mut client = launched.client();
    client.initialize();
    client.hears_that_the_tools_changed();
    let tools = client.ask(1, "tools/list", json!({}));
    assert_eq!(tools["tools"][0]["name"], "build_harness");
    let before = launched.cargo_ran();
    launched.checks_the_pull_request_out();
    let asked = client.ask(2, "tools/call", json!({"name": "build_harness"}));
    assert_eq!(asked["isError"], true, "{asked}");
    let told = asked["content"][0]["text"].as_str().unwrap();
    assert!(told.contains("pull request 123"), "{told}");
    client.closes();
    assert_eq!(launched.cargo_ran(), before);
}
