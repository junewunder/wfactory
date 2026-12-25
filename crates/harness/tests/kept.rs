#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};

use support::{git, logged, told, wfactory};
use wf::{Value, json};

fn hook_says_nothing(state: &Path, repo: &Path, command: &str) {
    let mut hook = wfactory(state);
    hook.args(["hook", "claude-code"])
        .current_dir(repo)
        .env("WF_STATE_DIR", state);
    let input = json!({
        "session_id": "s1",
        "cwd": repo,
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": command},
    });
    let output = told(hook, &input);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
}

fn way_back(state: &Path) -> String {
    let fired = logged(state, "guard.fired");
    let last = fired.last().unwrap();
    assert_eq!(last["guard"], "uncommitted", "{last}");
    last["instead"].as_str().unwrap().to_owned()
}

fn kept(state: &Path, repo: &Path, args: &[&str]) -> Value {
    let output = wfactory(state)
        .args(["--json", "kept"])
        .args(args)
        .current_dir(repo)
        .env("WF_STATE_DIR", state)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn what_a_reset_and_clean_threw_away_is_kept_and_comes_back_though_the_guard_only_watches() {
    let world = tempfile::tempdir().unwrap();
    let state = world.path().join("state");
    std::fs::create_dir(&state).unwrap();
    let repo = world.path().canonicalize().unwrap().join("a repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("tracked"), "committed").unwrap();
    git(&repo, &["add", "tracked"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let throws_away = "git reset --hard && git clean -fd";
    hook_says_nothing(&state, &repo, throws_away);

    std::fs::write(repo.join("tracked"), "changed").unwrap();
    std::fs::write(repo.join("loose"), "untracked").unwrap();
    let before = git(&repo, &["status", "--porcelain"]);
    hook_says_nothing(&state, &repo, throws_away);
    git(&repo, &["reset", "-q", "--hard"]);
    git(&repo, &["clean", "-q", "-fd"]);

    let listed = kept(&state, &repo, &["list"]);
    let [copy] = listed.as_array().unwrap().as_slice() else {
        panic!("not one copy: {listed}");
    };
    assert_eq!(copy["files"], json!(["loose", "tracked"]));
    assert_eq!(copy["session"], "s1");
    assert_eq!(copy["command"], throws_away);

    let id = copy["id"].as_str().unwrap();
    kept(&state, &repo, &["restore", id]);
    assert_eq!(git(&repo, &["status", "--porcelain"]), before);
    assert_eq!(std::fs::read(repo.join("tracked")).unwrap(), b"changed");
    assert_eq!(std::fs::read(repo.join("loose")).unwrap(), b"untracked");

    kept(&state, &repo, &["drop", id]);
    assert_eq!(kept(&state, &repo, &["list"]), json!([]));
    let fired = logged(&state, "guard.fired");
    assert_eq!(fired.len(), 1, "{fired:?}");
    assert_eq!(
        (&fired[0]["guard"], &fired[0]["watching"]),
        (&json!("uncommitted"), &json!(true))
    );
}

#[test]
fn a_script_refused_for_too_large_files_leaves_no_copy_of_what_its_earlier_lines_discard() {
    let world = tempfile::tempdir().unwrap();
    let state = world.path().join("state");
    std::fs::create_dir(&state).unwrap();
    let repo = world.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("small.txt"), "committed").unwrap();
    git(&repo, &["add", "small.txt"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    std::fs::write(repo.join("small.txt"), "changed").unwrap();
    let script = "git checkout -- small.txt\ngit clean -fd\n";
    std::fs::write(repo.join("a.sh"), script).unwrap();
    let large = std::fs::File::create(repo.join("large.bin")).unwrap();
    large
        .set_len(guards::uncommitted::MOST_UNTRACKED_BYTES + 1)
        .unwrap();

    hook_says_nothing(&state, &repo, "bash a.sh");
    let fired = logged(&state, "guard.fired");
    let [refused] = fired.as_slice() else {
        panic!("not one guard fired: {fired:?}");
    };
    assert_eq!(refused["guard"], "uncommitted", "{refused}");
    assert_eq!(refused["watching"], true, "{refused}");
    assert_eq!(refused["answer"], "refuse", "{refused}");
    assert_eq!(refused["script"], "a.sh:2", "{refused}");
    let instead = refused["instead"].as_str().unwrap();
    assert!(instead.contains("delete the large ones"), "{instead}");
    assert_eq!(kept(&state, &repo, &["list"]), json!([]));

    std::fs::remove_file(repo.join("large.bin")).unwrap();
    hook_says_nothing(&state, &repo, "bash a.sh");
    let listed = kept(&state, &repo, &["list"]);
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
}

#[test]
fn the_command_the_guard_names_brings_back_a_deleted_branch_and_a_removed_work_tree() {
    let world = tempfile::tempdir().unwrap();
    let state = world.path().join("state");
    std::fs::create_dir(&state).unwrap();
    let repo = world.path().canonicalize().unwrap().join("a repo");
    let tree = repo.with_file_name("a tree");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    let commit = |folder: &Path, file: &str| {
        std::fs::write(folder.join(file), file).unwrap();
        git(folder, &["add", file]);
        git(folder, &["commit", "-q", "-m", file]);
        git(folder, &["rev-parse", "HEAD"])
    };
    commit(&repo, "first");
    git(&repo, &["switch", "-q", "-c", "x"]);
    commit(&repo, "second");
    let on_the_branch = commit(&repo, "third");
    git(&repo, &["switch", "-q", "main"]);
    let shown = tree.to_str().unwrap();
    git(&repo, &["worktree", "add", "-q", "--detach", shown]);
    let on_the_tree = commit(&tree, "fourth");
    std::fs::write(tree.join("loose"), "untracked").unwrap();
    let runs = |said: &str| {
        let (_, command) = said.split_once("run: ").unwrap();
        let ran = support::in_the_shell_of(world.path(), &state, None, command)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{command}: {ran:?}");
    };

    hook_says_nothing(&state, &repo, "git branch -D x");
    assert_eq!(kept(&state, &repo, &["list"])[0]["commits"], 2);
    let said = way_back(&state);
    assert_eq!(said.lines().count(), 1, "{said}");
    git(&repo, &["branch", "-q", "-D", "x"]);
    runs(&said);
    assert_eq!(git(&repo, &["rev-parse", "x"]), on_the_branch);

    hook_says_nothing(&state, &repo, "git worktree remove --force '../a tree'");
    let said = way_back(&state);
    git(&repo, &["worktree", "remove", "--force", shown]);
    let listed = kept(&state, &repo, &["list"]);
    let is_of_the_tree = |copy: &&Value| copy["made_again_with"].is_string();
    let copy = listed.as_array().unwrap().iter().find(is_of_the_tree);
    let copy = copy.unwrap();
    assert_eq!(copy["files"], json!(["loose"]));
    assert_eq!(copy["commits"], 1);
    let refused = wfactory(&state)
        .args(["kept", "restore", copy["id"].as_str().unwrap()])
        .current_dir(&repo)
        .env("WF_STATE_DIR", &state)
        .output()
        .unwrap();
    let why = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !refused.status.success() && why.contains("worktree add"),
        "{why}"
    );
    runs(&said);
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), on_the_tree);
    assert_eq!(std::fs::read(tree.join("loose")).unwrap(), b"untracked");
}

struct Past {
    dir: tempfile::TempDir,
}

impl Past {
    fn new() -> Past {
        let past = Past {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(past.repo()).unwrap();
        std::fs::create_dir_all(past.state()).unwrap();
        git(&past.repo(), &["init", "-q", "-b", "main"]);
        past
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("repo")
    }

    fn state(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("state")
    }

    fn opened(&self, session: &str, command: &str) {
        let folder = self
            .dir
            .path()
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(&self.repo()));
        std::fs::create_dir_all(&folder).unwrap();
        let line = json!({
            "type": "assistant", "uuid": "u", "sessionId": session, "cwd": self.repo(),
            "timestamp": "2026-01-01T00:00:00Z",
            "message": {"content": [
                {"type": "tool_use", "id": session, "name": "Bash", "input": {"command": command}}
            ]},
        });
        std::fs::write(folder.join(format!("{session}.jsonl")), format!("{line}\n")).unwrap();
    }

    fn log(&self, write: impl FnOnce()) {
        let (layer, guard) = logdb::open(
            &wf::log_path(&self.state()),
            String::from("fixture"),
            |error| panic!("{error}"),
        )
        .unwrap();
        test_log::captured_by(layer, write);
        drop(guard);
    }

    fn a_lane_ran(&self, job: i64, calls: &[(&str, &str)]) {
        let tools = calls
            .iter()
            .map(|(name, input)| lane::ToolCall {
                name: (*name).to_owned(),
                input: (*input).to_owned(),
                ..lane::ToolCall::default()
            })
            .collect();
        self.log(|| {
            lane::log_session_ended(&lane::SessionEnded {
                unit: wf::UnitId(3),
                attempt: 1,
                effect: 5,
                job: jobs::JobId(job),
                workspace: &self.state().join("work/unit-3-a1"),
                submit_command: &[],
                said: &lane::Said::Cant {
                    why: String::from("no"),
                    session: serde_json::from_value(json!({"id": "of-a-lane"})).unwrap(),
                },
                transcript: &lane::Transcript {
                    provider: String::from("claude"),
                    tools,
                    ..lane::Transcript::default()
                },
            });
        });
    }

    fn tried(&self, args: &[&str]) -> Value {
        let output = wfactory(self.dir.path())
            .args(["guard", "try", "--json"])
            .args(args)
            .current_dir(self.repo())
            .env("WF_STATE_DIR", self.state())
            .env(lane::CONFIG_DIR_VAR, self.dir.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

#[test]
fn a_guard_on_uncommitted_files_says_of_a_past_call_that_it_depends_on_the_state_then() {
    let past = Past::new();
    std::fs::write(past.repo().join("loose"), "uncommitted today").unwrap();
    past.opened("cleans", "git clean -fd");
    past.opened("quotes", "echo 'git clean -fd'");
    let tried = past.tried(&["uncommitted"]);
    assert_eq!(tried["would_have_stopped"]["calls"], 0);
    let depends = &tried["depends_on_the_state_then"];
    assert_eq!(
        (&depends["calls"], &depends["sessions"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(kept(&past.state(), &past.repo(), &["list"]), json!([]));
    assert_eq!(logged(&past.state(), "guard.fired"), [] as [Value; 0]);
}

#[test]
fn the_calls_of_lanes_are_read_from_the_log_and_those_of_an_opened_session_once() {
    let past = Past::new();
    let skips = "git commit --no-verify -m 'for acme'";
    let too_long = format!(
        "git push --no-verify {}",
        "x".repeat(lane::BASH_COMMAND_CHARS)
    );
    past.a_lane_ran(70, &[("Bash", skips), ("Bash", &too_long)]);
    past.a_lane_ran(71, &[("Bash", skips), ("Read", "{\"file_path\": \"/a")]);
    past.opened("took-a-unit", skips);
    past.log(|| {
        tracing::debug!(
            name: "session.tool",
            unit = 4, attempt = 1, session = "took-a-unit", n = 0, tool = "Bash", input = skips,
            "session.tool"
        );
    });
    let case = past.dir.path().join("case");
    let tried = past.tried(&["no-verify", "--case", case.to_str().unwrap()]);
    assert_eq!(
        (&tried["sessions_opened"], &tried["sessions_of_lanes"]),
        (&json!(1), &json!(1)),
        "{tried}"
    );
    let stopped = &tried["would_have_stopped"];
    assert_eq!(
        (&stopped["calls"], &stopped["sessions"]),
        (&json!(3), &json!(2))
    );
    assert_eq!(tried["calls_cut_short"], 1);
    assert_eq!(
        std::fs::read_to_string(case).unwrap(),
        "Example::runs(\"git commit --no-verify -m 'some text'\")\n"
    );
}
