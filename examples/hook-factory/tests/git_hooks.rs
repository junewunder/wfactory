#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use serde_json::{Value, json};
use test_services::command_in_world;

const TOKEN: &str = concat!("gh", "p_Ab3dE5gH7jK9mN1pQ3sT5vW7xY9zB1cD3fG5");
const FACTORY: &str = env!("CARGO_BIN_EXE_hook-factory");
const BUILD: &str = "target/release/hook-factory";
const INSTALL: [&str; 2] = ["guards", "install-git-hooks"];
const HOOKS: [&str; 2] = ["pre-commit", "pre-push"];
const AS_AN_AGENT: (&str, &str) = ("CURSOR_AGENT", "1");
const HOLDS_MAIN: (&str, &str) = ("HOOK_HELD_BRANCHES", "1");
const SESSION: (&str, &str) = ("CLAUDE_CODE_SESSION_ID", "0193b3c4-git");
const FILES: usize = 2000;
const TRIES_ON_A_BUSY_MACHINE: usize = 10;
const SET_BY_WHO_RUNS_THE_TESTS: &[&str] = &[
    "AI_AGENT",
    "CLAUDECODE",
    "CLAUDE_CODE_SESSION_ID",
    "CODEX_CI",
    "CODEX_SANDBOX",
    "CODEX_THREAD_ID",
    "COPILOT_CLI",
    "CURSOR_AGENT",
    "GEMINI_CLI",
    "OPENCODE",
    "WF_ATTEMPT",
    "WF_EFFECT",
    "WF_ITS_OWN_GIT",
    "WF_REVIEW",
    "WF_SUBMIT",
    "WF_UNIT",
    "GIT_INDEX_FILE",
];

struct World {
    dir: tempfile::TempDir,
}

#[track_caller]
fn passed(output: &Output) -> String {
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "{said}");
    said
}

#[track_caller]
fn refused(output: &Output) -> String {
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!output.status.success(), "it went on: {said}");
    said
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let world = World { dir };
        let top = world.at("");
        passed(&world.git_in(&top, &["init", "-q", "--bare", "-b", "main", "origin"], &[]));
        passed(&world.git_in(&top, &["init", "-q", "-b", "main", "a"], &[]));
        world.write(".gitignore", "/target\n.wf\n");
        world.write("examples/hook-factory/Cargo.toml", "");
        world.commits("first");
        passed(&world.git(&["remote", "add", "origin", "../origin"]));
        passed(&world.git(&["push", "-q", "-u", "origin", "main"]));
        passed(&world.git(&["remote", "set-head", "origin", "main"]));
        let build = world.repo().join(BUILD);
        std::fs::create_dir_all(build.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(FACTORY, build).unwrap();
        world
    }

    fn installed() -> World {
        let world = World::new();
        world.factory(&INSTALL);
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.at("a")
    }

    fn hook(&self, name: &str) -> PathBuf {
        self.repo().join(".git/hooks").join(name)
    }

    fn has_no_hook(&self) -> bool {
        HOOKS.iter().all(|name| !self.hook(name).exists())
    }

    fn command(&self, program: &str, folder: &Path, set: &[(&str, &str)]) -> Command {
        let mut command = command_in_world(program, self.dir.path());
        for name in SET_BY_WHO_RUNS_THE_TESTS {
            command.env_remove(name);
        }
        command
            .current_dir(folder)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Ada")
            .env("GIT_AUTHOR_EMAIL", "a@example.com")
            .env("GIT_COMMITTER_NAME", "Ada")
            .env("GIT_COMMITTER_EMAIL", "a@example.com")
            .env("HOOK_PACKS", "guards=sent-secret+forced-push")
            .env("HOOK_LIMIT_MS", "60000")
            .envs(set.iter().copied());
        command
    }

    fn git_in(&self, folder: &Path, args: &[&str], set: &[(&str, &str)]) -> Output {
        self.command("git", folder, set)
            .args(args)
            .output()
            .unwrap()
    }

    fn git_as(&self, args: &[&str], set: &[(&str, &str)]) -> Output {
        self.git_in(&self.repo(), args, set)
    }

    fn git(&self, args: &[&str]) -> Output {
        self.git_as(args, &[])
    }

    #[track_caller]
    fn factory(&self, args: &[&str]) -> String {
        let output = self
            .command(FACTORY, &self.repo(), &[])
            .args(args)
            .output()
            .unwrap();
        passed(&output);
        String::from_utf8(output.stdout).unwrap()
    }

    fn app_hears(&self, command: &str) -> String {
        let input = json!({
            "session_id": SESSION.1,
            "cwd": self.repo(),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        });
        let file = self.at("input.json");
        std::fs::write(&file, input.to_string()).unwrap();
        let output = self
            .command(FACTORY, &self.repo(), &[HOLDS_MAIN])
            .env("HOME", self.at(""))
            .args(["hook", "claude-code"])
            .stdin(std::fs::File::open(&file).unwrap())
            .output()
            .unwrap();
        passed(&output);
        let said: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
        said["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.repo().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn commits(&self, message: &str) {
        passed(&self.git(&["add", "-A"]));
        passed(&self.git(&["commit", "-q", "--no-verify", "-m", message]));
    }

    fn stages(&self, path: &str, text: &str) {
        self.write(path, text);
        passed(&self.git(&["add", path]));
    }

    fn has_pushed_topic_and_amended_it(&self) {
        passed(&self.git(&["switch", "-q", "-c", "topic"]));
        self.write("b", "one\n");
        self.commits("Greet the reader");
        passed(&self.git(&["push", "-q", "--no-verify", "origin", "topic"]));
        passed(&self.git(&["commit", "-q", "--no-verify", "--amend", "-m", "Greet all"]));
    }
}

#[test]
fn a_script_that_commits_a_staged_secret_fails_and_no_verify_gets_past() {
    let world = World::installed();
    world.stages("settings", &format!("first\n{TOKEN}\n"));
    world.write("settings", "first\n");
    os::write_program(world.at("commits.sh"), "#!/bin/sh\ngit commit -q -m x\n").unwrap();
    let script = world.at("commits.sh");
    let runs = |set: &[(&str, &str)]| {
        world
            .command("sh", &world.repo(), set)
            .arg(&script)
            .output()
            .unwrap()
    };
    for set in [&[][..], &[AS_AN_AGENT]] {
        let said = refused(&runs(set));
        assert!(said.contains("in settings, line 2"), "{said}");
        assert!(!said.contains(TOKEN), "{said}");
        assert_eq!(said.contains("--no-verify"), set.is_empty(), "{said}");
    }
    let log = world.factory(&["log", "--json", "--limit", "10000"]);
    assert_eq!(log.matches("\"guard.fired\"").count(), 2, "{log}");
    assert!(!log.contains(TOKEN), "{log}");
    passed(&world.git(&["commit", "-q", "--no-verify", "-m", "x"]));
    let said = refused(&world.git(&["push", "-q", "origin", "HEAD:refs/heads/new"]));
    assert!(said.contains("settings in commit"), "{said}");
    passed(&world.git(&["push", "-q", "--no-verify", "origin", "HEAD:refs/heads/new"]));
}

#[test]
fn what_guards_ask_git_is_logged_at_a_refused_commit_and_a_refused_push() {
    let world = World::installed();
    let git_runs = || {
        let log = world.factory(&["log", "--json", "--name", "git.run", "--limit", "10000"]);
        let runs: Vec<Value> = serde_json::from_str(&log).unwrap();
        runs.len()
    };
    world.stages("settings", TOKEN);
    refused(&world.git(&["commit", "-q", "-m", "x"]));
    let at_the_commit = git_runs();
    assert!(at_the_commit > 0);
    passed(&world.git(&["commit", "-q", "--no-verify", "-m", "x"]));
    assert_eq!(git_runs(), at_the_commit);
    refused(&world.git(&["push", "-q", "origin", "HEAD:refs/heads/new"]));
    assert!(git_runs() > at_the_commit);
}

#[test]
fn a_refused_push_to_an_address_with_a_sign_in_logs_what_git_was_asked_without_the_sign_in() {
    const PASSWORD: &str = "MADE-UP";
    let signed_in = format!("https://a:{PASSWORD}@example.invalid/r.git");
    let world = World::installed();
    world.has_pushed_topic_and_amended_it();
    let stays_here = "url.../origin.insteadOf";
    passed(&world.git(&["config", stays_here, &signed_in]));
    let log =
        |only: &[&str]| world.factory(&[&["log", "--json", "--limit", "10000"], only].concat());
    let asks_about_the_address = |log: &str| {
        log.matches("ls-remote --get-url https://example.invalid/r.git")
            .count()
    };

    let push = ["push", "-q", "--force", &signed_in, "topic"];
    let said = refused(&world.git_as(&push, &[AS_AN_AGENT]));
    assert!(said.contains("\"Greet the reader\" by Ada"), "{said}");
    let at_gits_hook = log(&[]);
    assert!(asks_about_the_address(&at_gits_hook) > 0, "{at_gits_hook}");
    assert!(!at_gits_hook.contains(PASSWORD), "{at_gits_hook}");

    assert_ne!(
        world.app_hears(&push.join(" ").replacen("push", "git push", 1)),
        ""
    );
    let at_both = log(&["--name", "git.run"]);
    assert!(
        asks_about_the_address(&at_both) > asks_about_the_address(&at_gits_hook),
        "{at_both}"
    );
    assert!(
        at_both.contains("remote.https://example.invalid/r.git.mirror"),
        "{at_both}"
    );
    assert!(!at_both.contains(PASSWORD), "{at_both}");
}

#[test]
fn only_what_the_commit_takes_is_judged_whatever_index_git_makes_for_it() {
    let world = World::installed();
    world.write("kept", "one\n");
    world.write("held-back", "one\n");
    world.commits("two files");
    world.write("held-back", TOKEN);
    world.stages("kept", "two\n");
    assert_eq!(passed(&world.git(&["commit", "-q", "-m", "x"])), "");
    world.write("kept", "three\n");
    passed(&world.git(&["add", "held-back"]));
    assert_eq!(passed(&world.git(&["commit", "-q", "-m", "x", "kept"])), "");
    passed(&world.git(&["reset", "-q"]));
    let said = refused(&world.git(&["commit", "-q", "-a", "-m", "x"]));
    assert!(said.contains("in held-back, line 1"), "{said}");
}

#[test]
fn a_push_that_drops_a_commit_is_refused_by_the_refs_git_hands_over() {
    let world = World::installed();
    world.has_pushed_topic_and_amended_it();
    for push in [
        &["push", "-q", "--force", "origin", "topic"][..],
        &["push", "-q", "--force-with-lease", "origin", "topic"],
        &["-c", "remote.origin.push=+refs/heads/topic", "push", "-q"],
        &[
            "push",
            "-q",
            "--force",
            "../origin",
            "HEAD:refs/heads/topic",
        ],
    ] {
        let said = refused(&world.git_as(push, &[AS_AN_AGENT]));
        assert!(
            said.contains("\"Greet the reader\" by Ada"),
            "{push:?}: {said}"
        );
        assert!(said.contains("git fetch origin topic"), "{push:?}: {said}");
    }
    passed(&world.git(&["branch", "kept", "HEAD"]));
    for source in [":/Greet all", "kept@{1 day ago}"] {
        let refspec = format!("{source}:refs/heads/topic");
        let push = ["push", "-q", "--force", "origin", &refspec];
        let said = refused(&world.git_as(&push, &[AS_AN_AGENT]));
        assert!(said.contains("\"Greet the reader\" by Ada"), "{said}");
    }
    let forced = ["push", "-q", "--force", "origin", "topic"];
    let said = passed(&world.git_as(
        &forced,
        &[("HOOK_WATCHES_GUARD", "forced-push"), AS_AN_AGENT],
    ));
    assert_eq!(said, "");
    passed(&world.git(&["commit", "-q", "--allow-empty", "--no-verify", "-m", "more"]));
    let plain = ["push", "-q", "--force", "origin", "topic"];
    assert_eq!(passed(&world.git_as(&plain, &[AS_AN_AGENT])), "");
}

#[test]
fn a_push_over_a_commit_this_clone_never_fetched_is_refused() {
    let world = World::installed();
    world.has_pushed_topic_and_amended_it();
    let top = world.at("");
    passed(&world.git_in(
        &top,
        &["clone", "-q", "-b", "topic", "origin", "other"],
        &[],
    ));
    let other = world.at("other");
    passed(&world.git_in(
        &other,
        &["commit", "-q", "--allow-empty", "-m", "theirs"],
        &[],
    ));
    passed(&world.git_in(&other, &["push", "-q"], &[]));
    let forced = ["push", "-q", "--force", "origin", "topic"];
    let said = refused(&world.git_as(&forced, &[AS_AN_AGENT]));
    assert!(said.contains("never fetched"), "{said}");
}

#[test]
fn a_rewrite_of_a_held_branch_is_refused_whatever_files_it_changes() {
    let world = World::installed();
    let set = [
        HOLDS_MAIN,
        AS_AN_AGENT,
        ("HOOK_PACKS", "guards=sent-secret"),
    ];
    let plain = ["push", "-q", "origin", "main"];
    let forced = ["push", "-q", "--force", "origin", "main"];
    world.write("src/a", "one\n");
    world.commits("Add the source");
    passed(&world.git(&["push", "-q", "--no-verify", "origin", "main"]));
    world.write("docs/a.md", "one\n");
    world.commits("Add a page");
    assert_eq!(passed(&world.git_as(&plain, &set)), "");
    passed(&world.git(&["reset", "-q", "--hard", "HEAD~2"]));
    world.write("docs/b.md", "two\n");
    world.commits("Add another page");
    let said = refused(&world.git_as(&forced, &set));
    assert!(said.contains("would write to main"), "{said}");
    let tracked = "refs/remotes/origin/main";
    passed(&world.git(&["update-ref", tracked, "HEAD~"]));
    let said = refused(&world.git_as(&forced, &set));
    assert!(said.contains("would write to main"), "{said}");
    passed(&world.git(&["fetch", "-q", "origin"]));
    passed(&world.git(&["reset", "-q", "--hard", tracked]));
    world.write("docs/b.md", "two\n");
    world.commits("Add another page");
    passed(&world.git(&["update-ref", tracked, "HEAD~3"]));
    assert_eq!(passed(&world.git_as(&plain, &set)), "");
}

#[test]
fn a_person_is_told_what_an_agent_is_refused_unless_it_is_a_secret() {
    let world = World::installed();
    let commit = ["commit", "-q", "-m", "x"];
    world.stages("docs/a.md", "one\n");
    assert_eq!(
        passed(&world.git_as(&commit, &[HOLDS_MAIN, AS_AN_AGENT])),
        ""
    );
    world.stages("c", "one\n");
    for started_as in [AS_AN_AGENT, ("WF_REVIEW", "1")] {
        let said = refused(&world.git_as(&commit, &[HOLDS_MAIN, started_as]));
        assert!(
            said.contains("main, the default branch of origin"),
            "{said}"
        );
    }
    let said = passed(&world.git_as(&commit, &[HOLDS_MAIN]));
    assert!(said.contains("which goes on"), "{said}");
    assert!(
        said.contains("main, the default branch of origin"),
        "{said}"
    );
    let push = ["push", "-q", "origin", "main"];
    let said = refused(&world.git_as(&push, &[HOLDS_MAIN, AS_AN_AGENT]));
    assert!(said.contains("would write to main"), "{said}");
    world.has_pushed_topic_and_amended_it();
    let said = passed(&world.git(&["push", "-q", "--force", "origin", "topic"]));
    assert!(said.contains("Greet the reader"), "{said}");
}

#[test]
fn a_code_a_person_allows_lets_that_commit_through_once() {
    let world = World::installed();
    world.stages("b", "one\n");
    let commit = ["commit", "-q", "-m", "x"];
    let said = refused(&world.git_as(&commit, &[HOLDS_MAIN, SESSION]));
    let code = said.trim().rsplit(' ').next().unwrap();
    world.factory(&["guards", "allow", code]);
    assert_eq!(passed(&world.git_as(&commit, &[HOLDS_MAIN, SESSION])), "");
    world.stages("b", "two\n");
    refused(&world.git_as(&commit, &[HOLDS_MAIN, SESSION]));
}

#[test]
fn a_call_a_person_let_through_the_apps_hook_passes_gits_once_and_only_as_that_call() {
    let world = World::installed();
    let commit = ["commit", "-q", "-m", "x"];
    let set = [HOLDS_MAIN, SESSION];
    let is_let_through = |command: &str| {
        let said = world.app_hears(command);
        let code = said.trim().rsplit(' ').next().unwrap();
        world.factory(&["guards", "allow", code]);
        assert_eq!(world.app_hears(command), "", "{command}");
    };
    world.stages("b", "one\n");
    is_let_through(&format!("gh issue create --title x --body {TOKEN}"));
    is_let_through("git push origin HEAD:main");
    refused(&world.git_as(&commit, &set));
    world.stages("settings", TOKEN);
    refused(&world.git_as(&commit, &[SESSION]));
    passed(&world.git(&["rm", "-q", "-f", "settings"]));

    is_let_through("git commit -q -m x");
    assert_eq!(passed(&world.git_as(&commit, &set)), "");
    let log = world.factory(&["log", "--json", "--limit", "10000"]);
    assert!(log.contains("\"waits_for_git\""), "{log}");
    let silenced = log.matches("\"guard.kept_silent\"").count();
    assert_eq!(silenced, 4, "{log}");
    world.stages("b", "two\n");
    refused(&world.git_as(&commit, &set));

    let push = ["push", "-q", "origin", "HEAD:main"];
    assert_eq!(passed(&world.git_as(&push, &set)), "");
    passed(&world.git(&["commit", "-q", "--no-verify", "-m", "x"]));
    refused(&world.git_as(&push, &set));

    is_let_through("git commit -q --allow-empty -m x && git push -q origin HEAD:main");
    let empty = ["commit", "-q", "--allow-empty", "-m", "x"];
    assert_eq!(passed(&world.git_as(&empty, &set)), "");
    assert_eq!(passed(&world.git_as(&push, &set)), "");
}

#[test]
fn where_the_repository_has_hooks_nothing_is_written_and_the_line_printed_works() {
    let prepares: [fn(&World); 4] = [
        |world| {
            passed(&world.git(&["config", "core.hooksPath", "../my hooks"]));
        },
        |world| world.write("lefthook.yml", ""),
        |world| os::write_program(world.hook("pre-push"), "#!/bin/sh\necho mine\n").unwrap(),
        |world| os::write_program(world.hook("pre-commit"), "#!/bin/sh\necho mine\n").unwrap(),
    ];
    for prepare in prepares {
        let world = World::new();
        std::fs::create_dir_all(world.hook("")).unwrap();
        prepare(&world);
        let before: Vec<_> = HOOKS
            .map(|name| std::fs::read(world.hook(name)).ok())
            .into();
        let said = world.factory(&INSTALL);
        assert!(said.contains("nothing was written"), "{said}");
        let after: Vec<_> = HOOKS
            .map(|name| std::fs::read(world.hook(name)).ok())
            .into();
        assert_eq!(before, after);
        world.factory(&[INSTALL[0], INSTALL[1], "--remove"]);
        let after: Vec<_> = HOOKS
            .map(|name| std::fs::read(world.hook(name)).ok())
            .into();
        assert_eq!(before, after);
    }

    let world = World::new();
    passed(&world.git(&["config", "core.hooksPath", "../my hooks"]));
    let said = world.factory(&["--json", INSTALL[0], INSTALL[1]]);
    let said: Value = serde_json::from_str(&said).unwrap();
    assert!(world.has_no_hook());
    std::fs::create_dir(world.at("my hooks")).unwrap();
    for (nth, hook) in HOOKS.iter().enumerate() {
        assert_eq!(said["lines_to_add"][nth]["hook"], *hook);
        let line = said["lines_to_add"][nth]["line"].as_str().unwrap();
        assert_eq!(line.lines().count(), 1);
        let text = format!("#!/bin/sh\nset -e\n{line}\n");
        os::write_program(world.at("my hooks").join(hook), text).unwrap();
    }
    world.stages("settings", TOKEN);
    let said = refused(&world.git(&["commit", "-q", "-m", "x"]));
    assert!(said.contains("in settings, line 1"), "{said}");
    passed(&world.git(&["rm", "-q", "-f", "settings"]));
    world.has_pushed_topic_and_amended_it();
    let forced = ["push", "-q", "--force", "origin", "topic"];
    let said = refused(&world.git_as(&forced, &[AS_AN_AGENT]));
    assert!(said.contains("Greet the reader"), "{said}");
    std::fs::remove_file(world.repo().join(BUILD)).unwrap();
    world.stages("settings", TOKEN);
    let said = passed(&world.git(&["commit", "-q", "-m", "x"]));
    assert!(said.contains("no build of this factory"), "{said}");
    assert_eq!(said.lines().count(), 1, "{said}");
}

#[test]
fn remove_takes_away_only_what_was_written_and_nobody_changed_since() {
    let remove = [INSTALL[0], INSTALL[1], "--remove"];
    let world = World::installed();
    assert!(world.factory(&INSTALL).contains("nothing changed"));
    world.factory(&remove);
    assert!(world.has_no_hook());
    world.factory(&INSTALL);
    let changed = std::fs::read_to_string(world.hook("pre-commit")).unwrap() + "echo mine\n";
    std::fs::write(world.hook("pre-commit"), &changed).unwrap();
    let said = world.factory(&INSTALL);
    assert!(said.contains("was changed since"), "{said}");
    let said = world.factory(&remove);
    assert!(said.contains("Left as it is"), "{said}");
    let left = std::fs::read_to_string(world.hook("pre-commit")).unwrap();
    assert_eq!(left, changed);
    assert!(!world.hook("pre-push").exists());
}

#[test]
fn a_linked_work_tree_is_judged_by_its_own_index() {
    let world = World::installed();
    passed(&world.git(&["worktree", "add", "-q", "-b", "side", "../tree"]));
    let tree = world.at("tree");
    std::fs::create_dir(tree.join("below")).unwrap();
    std::fs::write(tree.join("below/settings"), TOKEN).unwrap();
    passed(&world.git_in(&tree, &["add", "."], &[]));
    world.stages("fine", "one\n");
    assert!(!passed(&world.git(&["commit", "-q", "-m", "x"])).contains("settings"));
    for folder in [&tree, &tree.join("below")] {
        let said = refused(&world.git_in(folder, &["commit", "-q", "-m", "x"], &[]));
        assert!(said.contains("in below/settings, line 1"), "{said}");
    }
}

#[test]
fn without_a_build_that_can_answer_git_goes_on_after_one_line() {
    let world = World::installed();
    let build = world.repo().join(BUILD);
    std::fs::remove_file(&build).unwrap();
    for (nth, build_does) in [None, Some("exit 2"), Some("exit 1"), Some("kill -SEGV $$")]
        .into_iter()
        .enumerate()
    {
        if let Some(does) = build_does {
            os::write_program(&build, format!("#!/bin/sh\necho broken >&2\n{does}\n")).unwrap();
        }
        world.stages("settings", &format!("{nth} {TOKEN}\n"));
        let said = passed(&world.git(&["commit", "-q", "-m", "x"]));
        assert_eq!(said.lines().count(), 1, "{build_does:?}: {said}");
        assert!(said.contains("no build of this factory"), "{said}");
    }
    let said = passed(&world.git(&["push", "-q", "origin", "main"]));
    assert_eq!(said.lines().count(), 1, "{said}");
}

#[test]
fn a_commit_of_2000_files_is_delayed_by_less_than_a_second() {
    let world = World::installed();
    for nth in 0..FILES {
        let text = format!("let value = step({nth});\n").repeat(20);
        world.write(&format!("src/{}/{nth}.rs", nth % 40), &text);
    }
    passed(&world.git(&["add", "-A"]));
    let as_shipped = [("HOOK_LIMIT_MS", "500")];
    let took = |args: &[&str]| {
        let began = os::call_began();
        let said = passed(&world.git_as(args, &as_shipped));
        let took = began.elapsed();
        assert!(!said.contains("no build"), "{said}");
        passed(&world.git(&["reset", "-q", "--soft", "HEAD~"]));
        took
    };
    let delay = || {
        let with_the_hook = took(&["commit", "-q", "-m", "x"]);
        with_the_hook.saturating_sub(took(&["commit", "-q", "--no-verify", "-m", "x"]))
    };
    let shortest = (0..TRIES_ON_A_BUSY_MACHINE)
        .map(|_| delay())
        .find(|delay| *delay < Duration::from_secs(1));
    assert!(
        shortest.is_some(),
        "every try was delayed by a second or more"
    );
}

#[test]
fn guard_files_named_through_home() {
    let world = World::new();
    std::fs::write(world.at("notes"), TOKEN).unwrap();
    for command in [
        r#"gh issue comment 5 --body-file "$HOME/notes""#,
        r#"gh issue comment 5 --body-file "${HOME}/notes""#,
    ] {
        let said = world.app_hears(command);
        assert!(
            said.contains("notes, line 1"),
            "read the file named by {command}: {said}"
        );
        assert!(!said.contains(TOKEN));
    }
}

#[test]
fn share_the_push_refs_with_an_existing_hook_and_warn_if_it_read_them_first() {
    let world = World::new();
    let hook = world.hook("pre-push");
    os::write_program(&hook, "#!/bin/sh\ncat > .git/seen\n").unwrap();
    let instructions = world.factory(&["--json", INSTALL[0], INSTALL[1]]);
    let instructions: Value = serde_json::from_str(&instructions).unwrap();
    let line = instructions["lines_to_add"][1]["line"].as_str().unwrap();
    os::write_program(
        &hook,
        format!("#!/bin/sh\nset -e\n{line}\ncat > .git/seen\n"),
    )
    .unwrap();
    world.write("notes", "ready");
    world.commits("ready");
    let push = ["push", "-q", "origin", "main"];
    passed(&world.git(&push));
    let seen = std::fs::read_to_string(world.repo().join(".git/seen")).unwrap();
    assert!(
        seen.contains("refs/heads/main"),
        "pass git's input on to the existing hook: {seen}"
    );
    world.write("settings", TOKEN);
    world.commits("settings");
    assert!(refused(&world.git(&push)).contains("settings in commit"));
    os::write_program(&hook, format!("#!/bin/sh\ncat > .git/seen\n{line}\n")).unwrap();
    let said = world.git(&push);
    let why = String::from_utf8(said.stderr).unwrap();
    assert!(
        why.contains("before") && why.contains("stdin"),
        "warn about missing refs: {why}"
    );
}

#[test]
fn the_installed_hook_does_not_warn_when_there_is_nothing_to_push() {
    let world = World::installed();
    let said = passed(&world.git(&["push", "-q", "origin", "main"]));
    assert!(
        said.is_empty(),
        "an up-to-date push has no refs to check: {said}"
    );
}
