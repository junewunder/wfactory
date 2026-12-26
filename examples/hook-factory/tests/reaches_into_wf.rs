#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use test_services::command_in_world;

const GUARDS: (&str, &str) = ("HOOK_PACKS", "ready=no-verify");

struct World {
    dir: tempfile::TempDir,
}

#[derive(Clone, Copy)]
enum Who {
    SomeoneOpened,
    TheLaneOf(u32),
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(world.dir.path().join("repo")).unwrap();
        world.git(&["init", "-q", "-b", "main"]);
        world.git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        for unit in [1, 2] {
            let branch = format!("wf/unit-{unit}");
            let tree = format!(".wf/work/unit-{unit}-a1");
            world.git(&["worktree", "add", "-q", "-b", &branch, &tree]);
        }
        wf::add_unit(&world.at(".wf"), "Greet", "", "unit").unwrap();
        wf::add_unit(&world.at(".wf"), "Greet again", "", "unit").unwrap();
        world.git(&["update-ref", "refs/wf/candidate/t2.a1", "HEAD"]);
        world
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir
            .path()
            .canonicalize()
            .unwrap()
            .join("repo")
            .join(path)
    }

    fn scratch(&self) -> PathBuf {
        self.at("../scratch")
    }

    fn git(&self, args: &[&str]) {
        let ran = Command::new("git")
            .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
            .args(args)
            .current_dir(self.dir.path().join("repo"))
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
    }

    fn prefix_of(state_dir: &std::path::Path) -> String {
        let store = store::Store::open_to_read(&state_dir.join(wf::DATABASE_FILE)).unwrap();
        jobs::name_prefix(&store.id().to_string())
    }

    fn command(&self, who: Who, settings: &[(&str, &str)], args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.at(""))
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_PROJECT_DIR")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT");
        if let Who::TheLaneOf(unit) = who {
            command
                .env("WF_STATE_DIR", self.at(".wf"))
                .env("WF_UNIT", unit.to_string())
                .env("WF_ATTEMPT", "1")
                .env("WF_EFFECT", "1");
        }
        command.envs(settings.iter().copied());
        command
    }

    fn hears(&self, who: Who, settings: &[(&str, &str)], call: &Value) -> Option<String> {
        let (refused, broke) = self.hears_and_logs(who, settings, call);
        assert_eq!(broke, [Value::Null; 0]);
        refused
    }

    fn hears_and_logs(
        &self,
        who: Who,
        settings: &[(&str, &str)],
        call: &Value,
    ) -> (Option<String>, Vec<Value>) {
        let folder = match who {
            Who::SomeoneOpened => self.at(""),
            Who::TheLaneOf(unit) => self.at(&format!(".wf/work/unit-{unit}-a1")),
        };
        let mut event = json!({
            "session_id": "s1", "cwd": folder, "hook_event_name": "PreToolUse",
        });
        for (name, value) in call.as_object().unwrap() {
            event[name] = value.clone();
        }
        let mut hook = self
            .command(who, settings, &["hook", "claude-code"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = hook.stdin.take().unwrap();
        stdin.write_all(event.to_string().as_bytes()).unwrap();
        drop(stdin);
        let output = hook.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let log = self
            .command(who, settings, &["log", "--json", "--limit", "10000"])
            .output();
        let log = String::from_utf8(log.unwrap().stdout).unwrap();
        let mut broke: Vec<Value> = serde_json::from_str(&log).unwrap();
        broke.retain(|event| event["name"] == "guard.broke");
        if output.stdout.is_empty() {
            return (None, broke);
        }
        let said: Value = serde_json::from_slice(&output.stdout).unwrap();
        let said = &said["hookSpecificOutput"];
        assert_eq!(said["permissionDecision"], "deny", "{said}");
        let reason = said["permissionDecisionReason"].as_str().unwrap();
        (Some(reason.to_owned()), broke)
    }

    fn refusal(&self, who: Who, command: &str) -> Option<String> {
        self.hears(who, &[GUARDS], &runs(command))
    }

    fn refuses(&self, who: Who, command: &str, names: &str) {
        let refused = self.refusal(who, command);
        let refused = refused.unwrap_or_else(|| panic!("{command} passed"));
        assert!(refused.contains(names), "{command}: {refused}");
    }

    fn passes(&self, who: Who, command: &str) {
        assert_eq!(self.refusal(who, command), None, "{command}");
    }
}

fn put_git_in_front(world: &World, asked: &str, answers: &str) -> String {
    let path = std::env::var("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|folder| folder.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    let folder = world.at("../in-front");
    std::fs::create_dir_all(&folder).unwrap();
    let git = folder.join("git");
    let script = format!(
        "#!/bin/sh\nfor word; do if [ \"$word\" = {asked} ]; then\n{answers}\nfi; done\nexec {real} \"$@\"\n",
        answers = answers.replace("REAL", &real.to_string_lossy()),
        real = real.display(),
    );
    os::write_program(&git, script).unwrap();
    format!("{}:{path}", folder.display())
}

fn runs(command: &str) -> Value {
    json!({"tool_name": "Bash", "tool_input": {"command": command}})
}

fn edits(file: &std::path::Path) -> Value {
    json!({
        "tool_name": "Edit",
        "tool_input": {"file_path": file, "old_string": "a", "new_string": "b"},
    })
}

#[test]
fn stopping_a_service_is_refused_with_the_command_of_the_factory_it_belongs_to() {
    let world = World::new();
    let prefix = World::prefix_of(&world.at(".wf"));
    let tail = prefix.trim_start_matches("wf-").trim_end_matches('-');
    let who = Who::SomeoneOpened;
    let job = format!("systemctl --user stop {prefix}36.service");
    world.refuses(who, &job, " job stop 36`");
    world.refuses(Who::TheLaneOf(1), &job, " job stop 36`");
    let keeper = format!("systemctl --user disable --now wf-keeper-{tail}.service");
    world.refuses(who, &keeper, " down`");
    let planned = format!("systemctl --user kill wf-at-{tail}-4");
    world.refuses(who, &planned, " at cancel 4`");
    for ends in ["stop", "disable --now"] {
        let timer = format!("systemctl --user {ends} wf-at-{tail}-4.timer");
        world.refuses(who, &timer, " at cancel 4`");
    }
    world.refuses(who, "systemctl --user stop 'wf-*'", " down`");
    world.refuses(
        who,
        "systemctl --user stop wf-ab12-36.service",
        "a service of another factory",
    );
    world.passes(who, &format!("systemctl --user status {prefix}36.service"));
    world.passes(who, "systemctl --user stop paper-feeder.service");
    world.passes(who, "hook-factory job stop 36");
    world.passes(who, "hook-factory down");
}

#[test]
fn a_listed_factory_is_named_when_a_service_of_it_is_to_be_stopped() {
    let world = World::new();
    let theirs = world.at("../theirs");
    std::fs::create_dir(&theirs).unwrap();
    let made = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&theirs)
        .status();
    assert!(made.unwrap().success());
    let added = world
        .command(Who::SomeoneOpened, &[], &["tracker", "add", "Greet"])
        .current_dir(&theirs)
        .output()
        .unwrap();
    assert!(added.status.success(), "{added:?}");
    let state = theirs.canonicalize().unwrap().join(".wf");
    let stop = format!("systemctl --user stop {}7", World::prefix_of(&state));
    let refused = world.refusal(Who::SomeoneOpened, &stop).unwrap();
    assert!(
        refused.contains("another factory, hook-factory"),
        "{refused}"
    );
    assert!(refused.contains(&*state.to_string_lossy()), "{refused}");
    assert!(refused.contains("hook-factory job stop 7"), "{refused}");
}

#[test]
fn the_state_directory_is_read_and_never_written() {
    let world = World::new();
    let who = Who::SomeoneOpened;
    world.passes(
        who,
        "sqlite3 -readonly .wf/state.db \"select id from unit\"",
    );
    world.passes(who, "cat .wf/state.db > copy.db");
    world.passes(who, "cp .wf/state.db copy.db && ls .wf/jobs");
    let update = "sqlite3 .wf/state.db \"update unit set state = 'done'\"";
    world.refuses(who, update, "sqlite3 -readonly");
    world.refuses(
        who,
        "cd .wf && sqlite3 state.db 'vacuum'",
        "sqlite3 -readonly",
    );
    world.refuses(who, "rm -rf .wf/jobs", "state directory");
    world.refuses(who, "echo a > .wf/log.db", "state directory");
    world.refuses(
        Who::TheLaneOf(1),
        "sqlite3 \"$WF_STATE_DIR/state.db\" 'vacuum'",
        "sqlite3 -readonly",
    );
    world.passes(who, "git worktree remove --force .wf/update/0123/tree");
}

#[test]
fn a_scratch_folder_is_the_agents_to_write_and_the_rest_of_scratch_is_not() {
    let world = with_state_ignored();
    for who in [Who::SomeoneOpened, Who::TheLaneOf(1)] {
        for kind in ["new", "shared"] {
            let made = world
                .command(who, &[], &["scratch", kind, "data"])
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
            let made = String::from_utf8(made.stdout).unwrap();
            let folder = made.trim_end();
            assert!(std::path::Path::new(folder).is_dir(), "{made}");
            std::fs::write(format!("{folder}/keep"), "tracked").unwrap();
            world.git(&["add", "-f", &format!("{folder}/keep")]);
            std::fs::write(format!("{folder}/notes"), "a").unwrap();
            world.passes(who, &format!("cd {folder} && git clean -fx"));
            world.passes(who, &format!("git -C {folder} clean -fdx"));
            world.passes(who, &format!("echo a > {folder}/notes"));
            world.passes(who, &format!("cd {folder} && sqlite3 calls.db 'vacuum'"));
            world.passes(who, &format!("rm -r {folder}/old"));
            let edit = edits(&std::path::Path::new(folder).join("run.sh"));
            assert_eq!(world.hears(who, &[GUARDS], &edit), None);
        }
        let state = world.at(".wf");
        let all = format!("rm -rf {}/scratch/new", state.display());
        world.refuses(who, &all, "state directory");
        let beside = format!("echo a > {}/notes", state.display());
        world.refuses(who, &beside, " scratch new NAME`");
    }
}

#[test]
fn names_handed_on_by_find_or_xargs_are_held_to_the_same() {
    let world = World::new();
    std::fs::create_dir_all(world.at(".wf/jobs")).unwrap();
    let who = Who::SomeoneOpened;
    for command in [
        "find .wf/jobs -name '*.out' -exec rm {} +",
        "find .wf/prompts -type f -exec rm {} \\;",
        "ls -d .wf/jobs/* | xargs rm",
    ] {
        world.refuses(who, command, "state directory");
    }
    for command in [
        "find .wf/jobs -name '*.out' -exec grep -l failed {} +",
        "find .wf/jobs -name '*.out' -exec cat {} \\;",
        "ls -d .wf/jobs/* | xargs cat",
        "find . -name '*.orig' -exec rm {} +",
    ] {
        world.passes(who, command);
    }
    let own = "find . -name '*.orig' -exec rm {} + && ls -d *.tmp | xargs rm";
    world.passes(Who::TheLaneOf(1), own);
}

#[test]
fn a_for_loop_can_read_job_output_but_cannot_change_it() {
    let world = World::new();
    let who = Who::SomeoneOpened;
    for command in [
        r#"for f in .wf/jobs/*; do rm "$f"; done"#,
        r#"for f in .wf/jobs/*; do sed -i s/a/b/ "$f"; done"#,
        r#"for f in .wf/jobs/*; do : > "$f"; done"#,
        r#"for f in .wf/jobs/*; do echo x | tee "$f"; done"#,
        r#"for f in .wf/jobs/*; do touch "$f"; done"#,
        r#"for f in .wf/jobs/1.out .wf/jobs/2.out; do > "$f"; done"#,
        r#"for f in .wf/jobs/1.out; do echo x; > "$f"; done"#,
        r#"for f in .wf/jobs/1.out; do { echo x; } > "$f"; done"#,
        r#"for d in .wf/jobs; do for f in "$d"/*; do rm "$f"; done; done"#,
        r#"for d in .wf/jobs; do ls -d "$d"/* | xargs rm; done"#,
        r#"for f in .wf/jobs/*; do echo "$f" | xargs rm; done"#,
        r#"for d in .wf/jobs; do f="$d/1.out"; rm "$f"; done"#,
        r#"for file in copy .wf/jobs/1.out; do sed -i s/a/b/ "${file}"; done"#,
        r#"for dir in .wf/jobs; do echo x > "$dir/1.out"; done"#,
    ] {
        world.refuses(who, command, "state directory");
    }
    for command in [
        r#"for f in .wf/jobs/*; do tail -n 3 "$f"; done"#,
        r#"for f in .wf/jobs/*; do tail "$f" > copy; done"#,
        r#"for f in .wf/jobs/*; do < "$f"; done"#,
        r#"for d in .wf/jobs; do for f in "$d"/*; do tail "$f"; done; done"#,
        r#"for d in .wf/jobs; do ls -d "$d"/* | xargs tail; done"#,
        r#"for f in .wf/jobs/*; do echo "$f" | xargs tail; done"#,
        r#"for d in .wf/jobs; do f="$d/1.out"; tail "$f"; done"#,
        r#"for f in .wf/jobs/*; do cp "$f" copy; done"#,
        r#"for f in .wf/jobs/*; do rm '$f' "$file"; done"#,
        r#"for f in .wf/jobs/*; do cat "$f"; done; for f in copies/*; do rm "$f"; done"#,
    ] {
        world.passes(who, command);
    }
}

#[test]
fn a_state_path_that_is_only_searched_for_is_no_file_handed_on() {
    let world = World::new();
    let who = Who::SomeoneOpened;
    for command in [
        "grep -rl '.wf/jobs' docs | xargs sed -i 's#.wf/jobs#.wf/runs#'",
        "rg -l .wf/state.db crates | xargs sed -i s/a/b/",
        "find docs -type f | xargs grep -l .wf/jobs | xargs sed -i s/a/b/",
    ] {
        world.passes(who, command);
    }
    let removes_what_it_found = "find .wf/jobs | xargs grep -l failed | xargs rm";
    world.refuses(who, removes_what_it_found, "state directory");
}

#[test]
fn names_ls_prints_of_a_folder_are_taken_from_where_the_next_command_runs() {
    let world = World::new();
    std::fs::create_dir_all(world.at(".wf/jobs")).unwrap();
    let who = Who::SomeoneOpened;
    for command in [
        "ls .wf/jobs | xargs -I{} cp .wf/jobs/{} {}",
        "ls .wf/jobs | xargs -I{} sh -c 'tail -n 5 .wf/jobs/{} > {}'",
    ] {
        world.passes(who, command);
    }
    for command in [
        "ls -d .wf/jobs/* | xargs rm",
        "ls .wf/jobs/* | xargs rm",
        "ls .wf/jobs | xargs -I{} rm .wf/jobs/{}",
        "cd .wf/jobs && ls | xargs rm",
    ] {
        world.refuses(who, command, "state directory");
    }
}

#[test]
fn a_copy_of_another_lanes_work_is_taken_without_changing_its_tree() {
    let world = World::new();
    let lane = Who::TheLaneOf(1);
    for copies in [
        "format-patch --stdout main",
        "format-patch -o /tmp/copy main",
        "archive HEAD | tar -x -C /tmp/copy",
        "merge-tree --write-tree main HEAD",
    ] {
        world.passes(lane, &format!("git -C ../unit-2-a1 {copies}"));
    }
    for writes in ["format-patch main", "archive -o one.tar HEAD"] {
        let command = format!("git -C ../unit-2-a1 {writes}");
        world.refuses(lane, &command, "of unit 2");
    }
}

#[test]
fn a_clean_without_paths_or_d_can_take_files_directly_in_the_jobs_folder() {
    let world = with_state_ignored();
    let who = Who::SomeoneOpened;
    std::fs::create_dir_all(world.at(".wf/jobs/older")).unwrap();
    std::fs::write(world.at(".wf/jobs/keep"), "tracked").unwrap();
    world.git(&["add", "-f", ".wf/jobs/keep"]);
    std::fs::write(world.at(".wf/jobs/older/1.out"), "a").unwrap();
    let clean = "git -C .wf/jobs clean -fx";
    world.passes(who, clean);
    std::fs::write(world.at(".wf/jobs/2.out"), "b").unwrap();
    world.refuses(who, clean, "state directory");
    world.refuses(who, "cd .wf/jobs && git clean -fx", "state directory");
    world.passes(who, "git -C .wf/jobs clean -fx -e 2.out");
    world.passes(who, "git -C .wf/jobs clean -nfx");
    assert!(world.at(".wf/jobs/2.out").exists());
}

#[test]
fn a_git_clean_that_takes_the_state_directory_with_it_is_refused() {
    let world = World::new();
    let who = Who::SomeoneOpened;
    std::fs::write(world.at(".gitignore"), ".wf/\ntarget/\n").unwrap();
    std::fs::create_dir_all(world.at("target")).unwrap();
    std::fs::write(world.at("target/a"), "a").unwrap();
    std::fs::create_dir_all(world.at(".wf/jobs")).unwrap();
    std::fs::write(world.at(".wf/jobs/1.out"), "a").unwrap();
    std::fs::create_dir_all(world.at("src")).unwrap();
    for command in [
        "git clean -fdx",
        "git clean -fdX",
        "git clean -ffdx",
        "git clean -f -d -x",
        "git clean -fdx .wf",
        "git clean -fx .",
        "git clean -fdx .wf/jobs",
        "git clean -fdx '.w*'",
        "git clean -fdx :/",
        "git clean -fdX -e .wf",
        "git -c clean.requireForce=false clean -dx",
        "cd src && git clean -fdx ..",
    ] {
        world.refuses(who, command, "state directory");
    }
    let of_a_lane = format!("git -C {} clean -fdx", world.at("").display());
    world.refuses(Who::TheLaneOf(1), &of_a_lane, "state directory");
    for command in [
        "git clean -fd",
        "git clean -ndx",
        "git clean -fdx --dry-run",
        "git clean -dx",
        "git clean -fx",
        "git clean -fdx target",
        "git clean -fdx 'targ*'",
        "git clean -fdx -e .wf",
        "cd src && git clean -fdx",
        "cd .git && git clean -fdx ..",
        "git -C .. clean -fdx repo",
    ] {
        world.passes(who, command);
    }
    world.passes(Who::TheLaneOf(1), "git clean -fdx");
    assert!(world.at(".wf/jobs/1.out").exists());
}

fn with_state_ignored() -> World {
    let world = World::new();
    std::fs::write(world.at(".gitignore"), ".wf/\ntarget/\n").unwrap();
    std::fs::create_dir_all(world.at("target")).unwrap();
    std::fs::write(world.at("target/a"), "a").unwrap();
    world
}

fn lists_and_then_misses(listed: &str, gone: &str) -> String {
    format!(
        "{listed}; printf 'warning: could not lstat %s\\n: No such file or directory\\n' {gone} >&2; exit 1"
    )
}

#[test]
fn state_that_git_names_is_refused_though_a_file_went_while_it_listed() {
    let world = with_state_ignored();
    let answers = lists_and_then_misses("REAL \"$@\"", ".wf/a.tmp");
    let path = put_git_in_front(&world, "clean", &answers);
    let settings = [GUARDS, ("PATH", path.as_str())];
    let refused = world.hears(Who::SomeoneOpened, &settings, &runs("git clean -fdx"));
    let refused = refused.expect("git clean -fdx passed");
    assert!(refused.contains("and with them files"), "{refused}");
}

#[test]
fn a_file_that_goes_from_a_folder_beside_the_state_refuses_nothing() {
    let world = with_state_ignored();
    let answers = lists_and_then_misses("echo 'Would remove other'", "target/a.tmp");
    let path = put_git_in_front(&world, "clean", &answers);
    let settings = [GUARDS, ("PATH", path.as_str())];
    for harmless in ["git clean -fdx -e .wf", "git clean -fdx 'targ*'"] {
        let refused = world.hears(Who::SomeoneOpened, &settings, &runs(harmless));
        assert_eq!(refused, None, "{harmless}");
    }
}

struct Unlooked<'a> {
    asked: &'a str,
    answers: &'a str,
    limit: &'a str,
    why: &'a str,
    spares: &'a str,
    refuses: &'a [&'a str],
}

impl Unlooked<'_> {
    fn is_refused_and_logged(&self) {
        let world = with_state_ignored();
        let path = put_git_in_front(&world, self.asked, self.answers);
        let hears = |limit: &str, command: &str| {
            let settings = [GUARDS, ("PATH", path.as_str()), ("HOOK_LIMIT_MS", limit)];
            world.hears_and_logs(Who::SomeoneOpened, &settings, &runs(command))
        };
        for harmless in ["git clean -fdx target", "git clean -ndx", "git clean -fd"] {
            let (refused, broke) = hears("60000", harmless);
            assert_eq!((refused, broke.len()), (None, 0), "{harmless}");
        }
        let (refused, broke) = hears(self.limit, self.spares);
        assert_eq!((refused, broke.len()), (None, 1), "{broke:?}");
        for (nth, command) in self.refuses.iter().enumerate() {
            let (refused, broke) = hears(self.limit, command);
            let refused = refused.unwrap_or_else(|| panic!("{command} passed: {broke:?}"));
            assert!(refused.contains("could not finish looking"), "{refused}");
            assert_eq!(broke.len(), nth + 2, "{broke:?}");
            let fields = &broke.last().unwrap()["fields"];
            assert_eq!(fields["guard"], "reaches-into-wf");
            let why = fields["why"].as_str().unwrap();
            assert!(why.contains(self.why), "{fields}");
        }
    }
}

const OUT_OF_MEMORY: Unlooked<'_> = Unlooked {
    asked: "clean",
    answers: "echo 'fatal: out of memory' >&2; exit 128",
    limit: "60000",
    why: "out of memory",
    spares: "git clean -fdx -e .wf",
    refuses: &[
        "git clean -fdx",
        "git clean -fdx -e target",
        "git clean -fdX -e .wf",
    ],
};

#[test]
fn a_git_clean_that_git_answers_about_too_late_is_refused_and_logged() {
    Unlooked {
        answers: "exec sleep 60",
        limit: "2000",
        why: "no answer within",
        refuses: &["git clean -fdx"],
        ..OUT_OF_MEMORY
    }
    .is_refused_and_logged();
}

#[test]
fn a_git_clean_that_git_fails_on_is_refused_and_logged_unless_its_words_spare_the_state() {
    OUT_OF_MEMORY.is_refused_and_logged();
    Unlooked {
        answers: "kill -9 $$",
        why: "was ended by",
        refuses: &["git clean -fdx"],
        ..OUT_OF_MEMORY
    }
    .is_refused_and_logged();
}

#[test]
fn a_listing_cut_short_in_the_state_directory_before_it_names_it_is_refused_and_logged() {
    Unlooked {
        answers: &lists_and_then_misses("echo 'Would remove target/'", ".wf/a.tmp"),
        why: "could not lstat .wf/a.tmp",
        ..OUT_OF_MEMORY
    }
    .is_refused_and_logged();
}

#[test]
fn a_git_clean_in_a_work_tree_git_fails_to_find_is_refused_and_logged() {
    Unlooked {
        asked: "rev-parse",
        ..OUT_OF_MEMORY
    }
    .is_refused_and_logged();
    for asked in ["--show-toplevel", "--show-prefix"] {
        Unlooked {
            asked,
            refuses: &["git clean -fdx"],
            ..OUT_OF_MEMORY
        }
        .is_refused_and_logged();
    }
}

#[test]
fn a_git_clean_whose_need_of_force_git_cannot_tell_is_refused_and_logged() {
    Unlooked {
        asked: "config",
        spares: "git clean -dx -e .wf",
        refuses: &["git -c clean.requireForce=false clean -dx", "git clean -dx"],
        ..OUT_OF_MEMORY
    }
    .is_refused_and_logged();
}

#[test]
fn a_state_directory_the_session_chose_is_its_own_and_the_factorys_stays_guarded() {
    let world = World::new();
    std::fs::create_dir(world.scratch()).unwrap();
    let scratch = world.scratch().canonicalize().unwrap();
    wf::add_unit(&scratch, "Try", "", "unit").unwrap();
    let chosen = scratch.to_string_lossy().into_owned();
    let settings = [GUARDS, ("WF_STATE_DIR", chosen.as_str())];
    let says = |command: &str| world.hears(Who::SomeoneOpened, &settings, &runs(command));
    let prefix = World::prefix_of(&scratch);
    for own in [
        "sqlite3 \"$WF_STATE_DIR/state.db\" 'vacuum'",
        "rm -rf \"$WF_STATE_DIR/jobs\"",
        &format!("systemctl --user stop {prefix}1.service"),
    ] {
        assert_eq!(says(own), None, "{own}");
    }
    assert!(says("sqlite3 .wf/state.db 'vacuum'").is_some());
    let by_the_call = format!("WF_STATE_DIR={chosen} sqlite3 {chosen}/state.db 'vacuum'");
    world.passes(Who::SomeoneOpened, &by_the_call);
}

#[test]
fn a_lanes_session_changes_its_own_work_tree_and_no_other() {
    let world = World::new();
    let lane = Who::TheLaneOf(1);
    let own = world.at(".wf/work/unit-1-a1/a.txt");
    let other = world.at(".wf/work/unit-2-a1/a.txt");
    assert_eq!(world.hears(lane, &[GUARDS], &edits(&own)), None);
    for who in [lane, Who::SomeoneOpened] {
        let refused = world.hears(who, &[GUARDS], &edits(&other)).unwrap();
        assert!(refused.contains("tracker tell 2"), "{refused}");
    }
    world.passes(lane, "echo a > a.txt && git add -A && git commit -m a");
    world.passes(lane, "git -C ../unit-2-a1 status && cat ../unit-2-a1/a.txt");
    for reads in [
        "branch --show-current",
        "branch -vv",
        "stash list",
        "tag -l",
        "-c color.ui=false log",
    ] {
        world.passes(lane, &format!("git -C ../unit-2-a1 {reads}"));
    }
    world.refuses(lane, "git -C ../unit-2-a1 branch new", "of unit 2");
    world.refuses(lane, "git -C ../unit-2-a1 stash", "of unit 2");
    world.refuses(lane, "git -C ../unit-2-a1 reset HEAD~1", "of unit 2");
    world.refuses(lane, "git branch -M wf/unit-2 mine", "of unit 2");
    world.refuses(lane, "rm ../unit-2-a1/a.txt", "of unit 2");
}

#[test]
fn an_opened_session_changes_the_work_tree_of_the_unit_it_took() {
    let world = World::new();
    let who = Who::SomeoneOpened;
    let change = |unit: u32| format!("git -C .wf/work/unit-{unit}-a1 commit -am a");
    world.refuses(who, &change(1), "of unit 1");
    let took = ["tracker", "claim", "--holder", "claude-session-s1"];
    let took = world.command(who, &[], &took).output().unwrap();
    assert!(took.status.success(), "{took:?}");
    world.passes(who, &change(1));
    world.refuses(who, &change(2), "of unit 2");
}

#[test]
fn refs_of_wf_are_not_moved_or_deleted_but_read() {
    let world = World::new();
    let who = Who::SomeoneOpened;
    let candidate = "refs/wf/candidate/t2.a1";
    world.passes(who, "git for-each-ref refs/wf/");
    world.passes(who, "git update-ref refs/wf/let-through/main/a HEAD");
    world.passes(who, "git update-ref refs/heads/topic HEAD");
    world.passes(who, "git update-ref refs/wf/not-there HEAD");
    for command in [
        format!("git update-ref -d {candidate}"),
        format!("git update-ref {candidate} HEAD"),
        format!("git push origin :{candidate}"),
        format!("rm .git/{candidate}"),
    ] {
        world.refuses(who, &command, " tracker drop ");
    }
    world.refuses(
        who,
        "git for-each-ref --format='%(refname)' refs/wf | xargs -n1 git update-ref -d",
        " tracker drop ID`",
    );
    let elsewhere = tempfile::tempdir().unwrap();
    let made = Command::new("git")
        .args(["init", "-q"])
        .current_dir(elsewhere.path())
        .status();
    assert!(made.unwrap().success());
    let there = elsewhere.path().display();
    world.passes(who, &format!("git -C {there} update-ref -d {candidate}"));
}

#[test]
fn it_holds_beside_any_other_guard_and_a_factory_can_drop_it() {
    let world = World::new();
    let who = Who::SomeoneOpened;
    let writes = runs("rm -rf .wf/jobs");
    assert_eq!(world.hears(who, &[], &writes), None);
    let drops = [GUARDS, ("HOOK_DROPS_GUARD", "reaches-into-wf")];
    assert_eq!(world.hears(who, &drops, &writes), None);
    let listed = world.command(who, &[GUARDS], &["guards", "list"]).output();
    let listed = String::from_utf8(listed.unwrap().stdout).unwrap();
    let ours = listed
        .split("\n\n")
        .find(|one| one.starts_with("reaches-into-wf"));
    assert!(
        ours.unwrap().contains("wf, beside any other guard"),
        "{listed}"
    );
}
