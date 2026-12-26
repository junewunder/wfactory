#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods
)]

mod support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use support::HOLDS_THE_DIGEST_OF_THE_FACTORY;
use test_services::command_in_world;

const ONE: &str = "session-one";
const TWO: &str = "session-two";
const GH: &str = "#!/bin/sh\n[ -f \"$GH_ANSWER\" ] || { echo 'GitHub is out' >&2; exit 1; }\necho \"$*\" >> \"$GH_ANSWER.asked\"\ncat \"$GH_ANSWER\"\n";

struct World {
    dir: tempfile::TempDir,
}

fn sh(folder: &Path, script: &str) -> String {
    let ran = command_in_world("sh", folder)
        .args(["-ec", script])
        .current_dir(folder)
        .env("GIT_AUTHOR_NAME", "a")
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", "a")
        .env("GIT_COMMITTER_EMAIL", "a@example.com")
        .output()
        .unwrap();
    assert!(ran.status.success(), "{script}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

fn ids(part: &Value) -> Vec<&str> {
    let sessions = part["sessions"].as_array().unwrap().iter();
    sessions.map(|one| one["id"].as_str().unwrap()).collect()
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        for folder in ["repo", "bin", "config/projects/a-project"] {
            std::fs::create_dir_all(world.at(folder)).unwrap();
        }
        os::write_program(world.at("bin/gh"), GH).unwrap();
        world.sh(
            "git init -q -b main; git remote add origin git@github.com:o/r.git; printf 'a\\nb\\nc\\n' > file; git add .; GIT_AUTHOR_DATE=2026-01-01T00:00:00Z GIT_COMMITTER_DATE=2026-01-01T00:00:00Z git commit -qm first",
        );
        for session in [ONE, TWO] {
            world.hook(session, "SessionStart", &json!({"source": "startup"}));
        }
        world
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn sh(&self, script: &str) -> String {
        sh(&self.at("repo"), script)
    }

    fn command(&self, args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap();
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at("repo"))
            .env("HOME", self.at(""))
            .env("CLAUDE_CONFIG_DIR", self.at("config"))
            .env("WF_STATE_DIR", self.at("state"))
            .env("WF_GITHUB_FILE", self.at("github.json"))
            .env("XDG_CACHE_HOME", &*HOLDS_THE_DIGEST_OF_THE_FACTORY)
            .env("HOOK_TOGETHER", "1")
            .env("HOOK_LIMIT_MS", "60000")
            .env("PATH", format!("{}:{path}", self.at("bin").display()))
            .env("GH_ANSWER", self.at("gh-answer"))
            .env_remove("CLAUDE_PID")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn hook(&self, session: &str, event: &str, fields: &Value) {
        let mut input =
            json!({"session_id": session, "cwd": self.at("repo"), "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut child = self.command(&["hook", "claude-code"]).spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{output:?}"
        );
    }

    fn call(&self, session: &str, event: &str, command: &str) {
        let call = json!({"tool_name": "Bash", "tool_use_id": command, "tool_input": {"command": command}, "tool_response": {}});
        self.hook(session, event, &call);
    }

    fn runs(&self, session: &str, script: &str) {
        self.call(session, "PreToolUse", script);
        self.sh(script);
        self.call(session, "PostToolUse", script);
    }

    fn types(&self, session: &str, text: &str) {
        let now = wf::Timestamp::now();
        let line = json!({
            "type": "user", "uuid": now.to_string(), "sessionId": session,
            "timestamp": now.to_string(), "entrypoint": "cli", "cwd": self.at("repo"),
            "message": {"content": text},
        });
        let transcript = format!("config/projects/a-project/{session}.jsonl");
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.at(&transcript))
            .unwrap()
            .write_all(format!("{line}\n").as_bytes())
            .unwrap();
    }

    fn as_github_tells(&self, commit: &str) -> Value {
        let asked = format!("git log -1 --format='%an%n%ae%n%aI%n%P%n%B' {commit} --");
        let told = self.sh(&asked);
        let [name, email, date, parents, message] =
            told.splitn(5, '\n').collect::<Vec<_>>().try_into().unwrap();
        json!({
            "oid": commit, "message": message,
            "author": {"name": name, "email": email, "date": date},
            "parents": {"totalCount": parents.split_whitespace().count()},
        })
    }

    fn pull_request(&self, number: u64, merged_as: &str, commits: &[&str]) -> Value {
        let nodes: Vec<Value> = commits
            .iter()
            .map(|id| json!({"commit": self.as_github_tells(id)}))
            .collect();
        json!({
            "number": number, "url": format!("https://github.com/o/r/pull/{number}"),
            "state": "MERGED", "mergeCommit": {"oid": merged_as},
            "commits": {"totalCount": commits.len(), "nodes": nodes},
        })
    }

    fn github_knows(&self, commit: &str, pull_requests: &[Value]) {
        let mut object = self.as_github_tells(commit);
        object["associatedPullRequests"] = json!({"nodes": pull_requests});
        let answer = json!({"data": {"repository": {"c0": object}}});
        std::fs::write(self.at("gh-answer"), answer.to_string()).unwrap();
    }

    fn commits(&self, range: &str) -> Vec<String> {
        let listed = self.sh(&format!("git rev-list --reverse {range}"));
        listed.lines().map(str::to_owned).collect()
    }

    fn squashes(&self, branch: &str, message: &str) -> String {
        let commits = self.commits(&format!("main..{branch}"));
        let commits: Vec<&str> = commits.iter().map(String::as_str).collect();
        self.sh(&format!(
            "git switch -q main; git merge -q --squash {branch}; git commit -qm '{message}'"
        ));
        let squashed = self.sh("git rev-parse HEAD");
        self.github_knows(&squashed, &[self.pull_request(7, &squashed, &commits)]);
        squashed
    }

    fn has_units(&self, titles: &[&str]) -> rusqlite::Connection {
        let sql = rusqlite::Connection::open(self.at("state/state.db")).unwrap();
        for (id, title) in (1_i64..).zip(titles) {
            sql.execute(
                "INSERT INTO unit (id, key, title, state, attempt, created_at) VALUES (?1, ?2, ?3, 'queued', 1, 0)",
                rusqlite::params![id, format!("github:o/r#{id}"), title],
            )
            .unwrap();
        }
        sql
    }

    fn why(&self, place: &str) -> Output {
        self.command(&["why", place]).output().unwrap()
    }

    fn told(&self, place: &str) -> String {
        let output = self.why(place);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn parts(&self, place: &str) -> Vec<Value> {
        let output = self.command(&["--json", "why", place]).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let mut why: Value = serde_json::from_slice(&output.stdout).unwrap();
        serde_json::from_value(why["parts"].take()).unwrap()
    }

    fn part(&self, place: &str) -> Value {
        let mut parts = self.parts(place);
        assert_eq!(parts.len(), 1, "{parts:#?}");
        parts.remove(0)
    }
}

#[test]
fn a_line_reformatted_later_leads_to_the_session_that_wrote_it_and_what_was_asked_before() {
    let world = World::new();
    world.types(ONE, "greet the reader");
    world.types(ONE, "count the sheets");
    world.runs(
        ONE,
        "printf 'fold(sheet, twice)\\n' >> file; git commit -qam folds",
    );
    world.types(ONE, "now staple them");
    world.runs(ONE, "echo x >> file; git commit -qam staples");
    let wrote = world.sh("git rev-parse HEAD~1");

    world.types(TWO, "format everything");
    world.runs(
        TWO,
        "sed 's/^fold(sheet, twice)$/fold( sheet, twice, )/' file > new; mv new file; git commit -qam format; git rev-parse HEAD > .git-blame-ignore-revs; git add .; git commit -qm ignore",
    );
    world.runs(
        TWO,
        "sed 's/^fold/    fold/' file > new; mv new file; git commit -qam indent",
    );
    let plain = world.sh("git blame --porcelain -L4,4 file | head -n 1");
    assert!(!plain.starts_with(&wrote), "{plain}");

    let part = world.part("file:4");
    assert_eq!(part["commit"]["id"], wrote, "{part:#}");
    assert_eq!(ids(&part), [ONE], "{part:#}");
    assert_eq!(part["sessions"][0]["message"]["text"], "count the sheets");
    let staples = world.part("file:5");
    assert_eq!(
        staples["sessions"][0]["message"]["text"], "count the sheets",
        "what was typed once the session had changed the file is no reason: {staples:#}"
    );
    let told = world.told("file:4-5");
    for says in [
        "\nLine 4: commit ",
        "\n  By session session-one (claude-code)\n    Asked ",
        ":\n      count the sheets\nLine 5: commit ",
        ", as told above\n",
        "\n  Pull request: not known, ",
    ] {
        assert!(told.contains(says), "{says:?} is not in {told}");
    }
    assert!(!told.contains("staple them"), "{told}");
}

#[test]
fn a_line_in_no_commit_names_the_open_session_that_changed_the_file() {
    let world = World::new();
    world.types(ONE, "count the sheets");
    world.runs(ONE, "echo d >> file; echo new > new");
    let part = world.part("file:4");
    assert_eq!(part["commit"], Value::Null, "{part:#}");
    assert_eq!(ids(&part), [ONE], "{part:#}");
    assert_eq!(part["sessions"][0]["is_open"], true, "{part:#}");
    assert_eq!(part["sessions"][0]["message"]["text"], "count the sheets");
    assert_eq!(ids(&world.part("new:1")), [ONE]);
    assert_eq!(ids(&world.part("file:1")), [""; 0]);

    world.hook(ONE, "SessionEnd", &json!({"reason": "other"}));
    let told = world.told("file:4");
    assert!(told.contains("\nLine 4: in no commit yet\n"), "{told}");
    assert!(told.contains(", which is no longer open\n"), "{told}");

    world.sh("echo by hand > hand");
    let told = world.told("hand:1");
    assert!(told.ends_with("\n  Session: not known\n"), "{told}");
}

#[test]
fn a_commit_with_no_known_session_is_told_so_though_a_session_ran_just_before_and_after() {
    let world = World::new();
    world.types(ONE, "count the sheets");
    world.runs(ONE, "echo other > other; git add .; git commit -qm other");
    world.sh("echo by hand >> file; git commit -qam hand");
    world.runs(ONE, "echo more >> other; git commit -qam more");
    let hand = world.sh("git rev-parse HEAD~1");
    let part = world.part("file:4");
    assert_eq!(part["commit"]["id"], hand, "{part:#}");
    assert_eq!(ids(&part), [""; 0], "{part:#}");
    let told = world.told("file:4");
    assert!(told.contains(&hand[..10]), "{told}");
    assert!(told.ends_with("\n  Session: not known\n"), "{told}");
}

#[test]
fn a_commit_github_made_from_several_lists_the_sessions_of_the_pull_request() {
    let world = World::new();
    world.sh("git switch -q -c work");
    world.types(ONE, "count the sheets");
    world.runs(ONE, "echo one >> file; git commit -qam one");
    world.types(TWO, "write it down");
    world.runs(TWO, "echo two > notes; git add .; git commit -qm two");
    let commits = world.sh("git rev-parse HEAD~1 HEAD");
    let commits: Vec<&str> = commits.lines().collect();
    world.sh("git switch -q main; git merge -q --squash work; git commit -qm 'Count (#7)'");
    let squashed = world.sh("git rev-parse HEAD");

    let told = world.told("file:4");
    assert!(
        told.contains("the commit's title names #7; ") && told.contains("GitHub is out"),
        "{told}"
    );

    world.github_knows(
        &squashed,
        &[
            world.pull_request(9, "later", &[&squashed]),
            world.pull_request(7, &squashed, &commits),
        ],
    );
    let part = world.part("file:4");
    assert_eq!(part["commit"]["id"], squashed, "{part:#}");
    assert_eq!(part["commit"]["pull_requests"]["found"][0]["number"], 7);
    assert_eq!(ids(&part), [ONE, TWO], "{part:#}");
    assert_eq!(part["sessions"][0]["message"]["text"], "count the sheets");
    assert_eq!(part["sessions"][1]["message"], Value::Null);
    let told = world.told("file:4");
    let says = "\n  Pull request #7, whose 2 commits GitHub made into this one: https://github.com/o/r/pull/7\n  A commit of the pull request is by session session-one (claude-code)\n";
    assert!(told.contains(says), "{told}");
    let asked = std::fs::read_to_string(world.at("gh-answer.asked")).unwrap();
    assert!(asked.contains(&squashed), "{asked}");
}

fn unit_ids(part: &Value) -> Vec<i64> {
    let units = part["units"].as_array().unwrap().iter();
    units.map(|unit| unit["id"].as_i64().unwrap()).collect()
}

#[test]
fn a_squash_whose_message_ends_in_a_units_claim_still_names_the_session_beside_the_unit() {
    let world = World::new();
    world.has_units(&["Fold the paper"]);
    world.sh("git switch -q -c work");
    world.types(ONE, "count the sheets");
    world.runs(ONE, "echo one >> file; git commit -qam one");
    let claim = "Wf-Claim: github:o/r#1";
    world.sh(&format!(
        "echo two > notes; git add .; git commit -qm 'two\n\n{claim}'"
    ));
    world.squashes("work", &format!("Count (#7)\n\n* one\n\n* two\n\n{claim}"));
    let part = world.part("file:4");
    assert_eq!(unit_ids(&part), [1], "{part:#}");
    assert_eq!(ids(&part), [ONE], "{part:#}");
    assert_eq!(
        part["sessions"][0]["how"],
        "made_a_commit_of_the_pull_request"
    );
    assert_eq!(part["sessions"][0]["message"]["text"], "count the sheets");

    let wrote = world.sh("git rev-parse work~1");
    world.sh("git branch -q -D work; git reflog expire --expire=now --all; git gc -q --prune=now");
    world.sh(&format!("! git cat-file -e {wrote} 2>/dev/null"));
    let part = world.part("file:4");
    assert_eq!((unit_ids(&part), ids(&part)), (vec![1], vec![ONE]));
}

#[test]
fn a_squash_of_two_units_names_both_and_no_session_whose_call_only_ran_meanwhile() {
    let world = World::new();
    let sql = world.has_units(&["Fold the paper", "Bind the book"]);
    let hands_in = |unit: i64, tree: &str, does: &str| {
        let made = world.sh(&format!(
            "cd {tree}; {does}; git add .; git commit -qm by-unit-{unit}; git rev-parse HEAD HEAD~1"
        ));
        let (commit, base) = made.split_once('\n').unwrap();
        sql.execute(
            "INSERT INTO candidate (unit, attempt, commit_sha, base, handed_at, checked, checks) VALUES (?1, 1, ?2, ?3, 0, '{}', '[]')",
            rusqlite::params![unit, commit, base],
        )
        .unwrap();
    };
    let tree = "../state/work/unit-1-a1";
    world.sh(&format!("git worktree add -q -b work {tree}"));
    let commits = "git commit -q --allow-empty -m own";
    world.call(TWO, "PreToolUse", commits);
    hands_in(1, tree, "echo one >> file");
    hands_in(2, tree, "echo two > notes");
    world.sh(&format!("git worktree remove {tree}"));
    world.sh(commits);
    world.call(TWO, "PostToolUse", commits);
    let noted = world.sh("grep -rh . ../state/together");
    for commit in world.commits("main..work") {
        assert!(noted.contains(&commit), "no session is noted for {commit}");
    }

    world.squashes("work", "Count (#7)");
    let part = world.part("file:4");
    assert_eq!(unit_ids(&part), [1, 2], "{part:#}");
    assert_eq!(ids(&part), [""; 0], "{part:#}");
    let told = world.told("file:4");
    for unit in [
        "By unit 1 \"Fold the paper\"",
        "By unit 2 \"Bind the book\"",
    ] {
        assert!(told.contains(unit), "{told}");
    }

    std::fs::remove_file(world.at("gh-answer")).unwrap();
    world.sh("git switch -q -c rebased main~1; git cherry-pick work~2..work");
    let part = world.part("file:4");
    assert_ne!(part["commit"]["id"], world.sh("git rev-parse work~1"));
    assert_eq!(unit_ids(&part), [1], "{part:#}");
    assert_eq!(ids(&part), [""; 0], "{part:#}");
}

#[test]
fn a_commit_rebased_on_github_leads_to_the_one_it_was_and_not_to_the_rest_of_the_pull_request() {
    let world = World::new();
    world.sh("git switch -q -c work");
    world.types(TWO, "write it down");
    world.runs(TWO, "echo two > notes; git add .; git commit -qm two");
    world.sh("echo hand >> file; git commit -qam hand");
    let commits = world.commits("main..work");
    let commits: Vec<&str> = commits.iter().map(String::as_str).collect();
    world.sh("git switch -q main; echo x > apart; git add .; git commit -qm apart; git cherry-pick main..work");
    let rebased = world.sh("git rev-parse HEAD");
    world.github_knows(&rebased, &[world.pull_request(7, &rebased, &commits)]);

    let part = world.part("file:4");
    assert_eq!(part["commit"]["id"], rebased, "{part:#}");
    assert_eq!(ids(&part), [""; 0], "{part:#}");
    let told = world.told("file:4");
    let says = format!(
        "\n  Pull request #7, where it was {} before a rebase: https",
        &commits[1][..10]
    );
    assert!(told.contains(&says), "{told}");

    let notes = world.sh("git rev-parse HEAD~1");
    world.github_knows(&notes, &[world.pull_request(7, &rebased, &commits)]);
    let part = world.part("notes:1");
    assert_eq!(ids(&part), [TWO], "{part:#}");
}

#[test]
fn a_session_whose_changes_to_the_file_another_one_committed_is_named_beside_it() {
    let world = World::new();
    world.types(ONE, "count the sheets");
    world.runs(ONE, "echo one >> file; echo one > apart");
    world.types(TWO, "commit it all");
    world.runs(TWO, "git add .; git commit -qm swept");
    world.sh("git mv file moved; git commit -qm moves");
    let part = world.part("moved:4");
    assert_eq!(part["file_then"], "file", "{part:#}");
    assert_eq!(ids(&part), [ONE, TWO], "{part:#}");
    assert_eq!(part["sessions"][0]["how"], "had_changed_the_file");
    assert_eq!(part["sessions"][0]["message"]["text"], "count the sheets");
    assert_eq!(part["sessions"][1]["how"], "made_the_commit");
    assert_eq!(
        part["sessions"][1]["message"],
        Value::Null,
        "the session that only committed the file never changed it: {part:#}"
    );
}

#[test]
fn a_units_line_names_the_issue_and_the_command_that_shows_the_unit() {
    let world = World::new();
    let made = world.sh("git switch -q -c unit-1; echo x >> file; git commit -qam by-unit; git rev-parse HEAD HEAD~1; git switch -q main; git merge -q --ff-only unit-1");
    let (commit, base) = made.split_once('\n').unwrap();
    let sql = rusqlite::Connection::open(world.at("state/state.db")).unwrap();
    let added = world
        .command(&["tracker", "add", "Fold the paper"])
        .output()
        .unwrap();
    assert!(added.status.success(), "{added:?}");
    sql.execute(
        "INSERT INTO candidate (unit, attempt, commit_sha, base, handed_at, checked, checks) VALUES (1, 1, ?1, ?2, 0, '{}', '[]')",
        [commit, base],
    )
    .unwrap();
    let told = world.told("file:4");
    assert!(
        told.contains("\n  By unit 1 \"Fold the paper\": "),
        "{told}"
    );
    let part = world.part("file:4");
    let command = part["units"][0]["command"].as_str().unwrap();
    let shows = command.split_once(' ').unwrap().1;
    assert_eq!(shows, "tracker show 1");
    let args: Vec<&str> = shows.split(' ').collect();
    let shown = world.command(&args).output().unwrap();
    assert!(shown.status.success(), "{shown:?}");
}

#[test]
fn a_line_that_is_not_there_is_refused() {
    let world = World::new();
    for (place, why) in [
        ("file:9", "has only 3 lines"),
        ("gone:1", "there is no file gone here"),
    ] {
        let output = world.why(place);
        assert!(!output.status.success(), "{output:?}");
        let said = String::from_utf8(output.stderr).unwrap();
        assert!(said.contains(why), "{said}");
    }
}
