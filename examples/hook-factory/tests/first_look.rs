#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use test_services::command_in_world;

const SESSION: &str = "0193b3c4-first";
const NO: &str = "no";
const UNTOUCHED: &str = "and_untouched_since";
const SINCE: &str = "and_since";
const NOT_KNOWN: &str = "not_known";

type Found = (String, bool, bool, bool, bool);

static HOLDS_THE_DIGEST_OF_THE_FACTORY: LazyLock<PathBuf> = LazyLock::new(|| {
    let cache = Path::new(env!("CARGO_TARGET_TMPDIR")).join("first_look_cache");
    let aside = tempfile::tempdir().unwrap();
    let made = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), aside.path())
        .args(["job", "sweep"])
        .current_dir(aside.path())
        .env("HOME", aside.path())
        .env("WF_STATE_DIR", aside.path().join("state"))
        .env("XDG_CACHE_HOME", &cache)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    cache
});

struct World {
    dir: tempfile::TempDir,
}

fn git(folder: &Path, args: &[&str]) -> String {
    git_answers(Command::new("git").current_dir(folder), args)
}

fn git_long_ago(folder: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command.env("GIT_COMMITTER_DATE", "@1700000000 +0000");
    git_answers(command.current_dir(folder), args)
}

fn git_answers(command: &mut Command, args: &[&str]) -> String {
    let output = command
        .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn write(folder: &Path, name: &str, text: &str) {
    let file = folder.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

fn found(path: &str, letters: &str) -> Found {
    let has = |letter| letters.contains(letter);
    (path.to_owned(), has('s'), has('u'), has('d'), has('h'))
}

impl World {
    fn new() -> World {
        let world = World {
            dir: tempfile::tempdir().unwrap(),
        };
        let repo = world.repo();
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        for name in ["one", "two", "three", "sub/four", "sub/six"] {
            write(&repo, name, "first\n");
        }
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        let made = world.command(&["job", "sweep"]).output().unwrap();
        assert!(made.status.success(), "{made:?}");
        world
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    fn repo(&self) -> PathBuf {
        self.folder("repo")
    }

    fn with_another_tree(&self) -> PathBuf {
        git(
            &self.repo(),
            &["worktree", "add", "-q", "-b", "side", "../side"],
        );
        self.folder("side")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = command_in_world(env!("CARGO_BIN_EXE_hook-factory"), self.dir.path());
        command
            .args(args)
            .current_dir(self.repo())
            .env("HOME", self.folder(""))
            .env("WF_STATE_DIR", self.folder("state"))
            .env("XDG_CACHE_HOME", &*HOLDS_THE_DIGEST_OF_THE_FACTORY)
            .env("HOOK_HANDLERS", "looks-first")
            .env("HOOK_LIMIT_MS", "60000")
            .env_remove("CLAUDE_PID")
            .env_remove("HOOK_GUARDS")
            .env_remove("HOOK_START_LINES")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn hook_of(&self, mut command: Command, folder: &Path, event: &str, fields: &Value) -> Output {
        let mut input = json!({"session_id": SESSION, "cwd": folder, "hook_event_name": event});
        input
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let mut child = command.spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        child.wait_with_output().unwrap()
    }

    fn hook(&self, folder: &Path, event: &str, fields: &Value) {
        let output = self.hook_of(
            self.command(&["hook", "claude-code"]),
            folder,
            event,
            fields,
        );
        assert!(
            output.status.success() && output.stdout.is_empty() && output.stderr.is_empty(),
            "{output:?}"
        );
        assert_eq!(self.failures(), Vec::<String>::new());
    }

    fn starts(&self, source: &str) {
        self.hook(&self.repo(), "SessionStart", &json!({"source": source}));
    }

    fn before_running(&self, folder: &Path, command: &str) {
        let call = json!({"tool_name": "Bash", "tool_input": {"command": command}});
        self.hook(folder, "PreToolUse", &call);
    }

    fn after_running(&self, folder: &Path, command: &str) {
        let call = json!({"tool_name": "Bash", "tool_input": {"command": command}});
        self.hook(folder, "PostToolUse", &call);
    }

    fn before_editing(&self, folder: &Path, file: &Path) {
        let call = json!({"tool_name": "Edit", "tool_input": {"file_path": file}});
        self.hook(folder, "PreToolUse", &call);
    }

    fn told<const N: usize>(&self, folder: &Path, names: [&str; N]) -> [String; N] {
        let paths = names.map(|name| folder.join(name).display().to_string());
        let mut args = vec!["changed-before", SESSION];
        args.extend(paths.iter().map(String::as_str));
        let output = self.command(&args).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        let told: Vec<String> = text.lines().map(str::to_owned).collect();
        told.try_into().unwrap()
    }

    fn sql(&self, database: &str) -> rusqlite::Connection {
        rusqlite::Connection::open(self.folder("state").join(database)).unwrap()
    }

    fn failures(&self) -> Vec<String> {
        self.sql("log.db")
            .prepare("SELECT name || ' ' || fields FROM event WHERE name IN ('hook.failed', 'hook.panicked', 'hook.over_time')")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn trees_looked_in(&self) -> Vec<String> {
        self.sql("state.db")
            .prepare("SELECT work_tree FROM first_look ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn found_in(&self, tree: &Path) -> Vec<Found> {
        self.sql("state.db")
            .prepare(
                "SELECT CAST(path AS TEXT), staged, untracked, deleted, blob IS NOT NULL
                 FROM found_changed JOIN first_look ON first_look.id = found_changed.first_look
                 JOIN opened_session ON opened_session.id = first_look.opened_session
                 WHERE work_tree = ?1 AND session = ?2 ORDER BY path",
            )
            .unwrap()
            .query_map([tree.to_str().unwrap(), SESSION], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

#[test]
fn what_was_uncommitted_at_the_start_is_kept_and_told_from_what_the_session_changes() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "one", "theirs\n");
    write(&repo, "two", "theirs\n");
    write(&repo, "staged", "theirs\n");
    git(&repo, &["add", "staged"]);
    std::fs::remove_file(repo.join("three")).unwrap();
    git(&repo, &["rm", "-q", "--cached", "sub/four"]);
    write(&repo, "a new\nname é", "theirs\n");
    std::os::unix::fs::symlink("nowhere", repo.join("link")).unwrap();
    world.starts("startup");
    assert_eq!(
        world.found_in(&repo),
        [
            found("a new\nname é", "u"),
            found("link", "u"),
            found("one", "h"),
            found("staged", "sh"),
            found("sub/four", "suh"),
            found("three", "d"),
            found("two", "h"),
        ]
    );
    write(&repo, "two", "theirs\nmine\n");
    write(&repo, "three", "mine\n");
    write(&repo, "mine", "mine\n");
    write(&repo, "sub/five", "mine\n");
    std::fs::write(repo.join("staged"), "theirs\n").unwrap();
    assert_eq!(
        world.told(
            &repo,
            ["one", "staged", "link", "a new\nname é", "sub/four"]
        ),
        [UNTOUCHED; 5]
    );
    assert_eq!(world.told(&repo, ["two", "three"]), [SINCE; 2]);
    assert_eq!(
        world.told(&repo, ["mine", "sub/five", "never/there"]),
        [NO; 3]
    );
    assert_eq!(
        world.told(&repo, ["sub", "."]),
        [NOT_KNOWN; 2],
        "a folder that holds files changed before is not said to be unchanged"
    );
    std::fs::remove_file(repo.join("one")).unwrap();
    assert_eq!(world.told(&repo, ["one"]), [SINCE]);
}

#[test]
fn a_file_the_person_commits_meanwhile_is_no_longer_theirs_also_when_the_session_edits_it_then() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "one", "theirs\n");
    write(&repo, "two", "theirs\n");
    write(&repo, "new", "theirs\n");
    std::fs::remove_file(repo.join("three")).unwrap();
    world.starts("startup");
    git(&repo, &["add", "one", "new", "three"]);
    git(&repo, &["commit", "-q", "-m", "theirs"]);
    let names = ["one", "new", "three", "two"];
    assert_eq!(world.told(&repo, names), [NO, NO, NO, UNTOUCHED]);
    for name in names {
        write(&repo, name, "mine\n");
    }
    assert_eq!(world.told(&repo, names), [NO, NO, NO, SINCE]);
}

#[test]
fn a_file_in_an_untracked_folder_is_no_longer_theirs_while_it_is_committed() {
    let world = World::new();
    let repo = world.repo();
    for name in ["notes/a", "notes/b", "notes/c", "part/a", "part/b"] {
        write(&repo, name, "theirs\n");
    }
    world.starts("startup");
    assert_eq!(
        world.found_in(&repo),
        [found("notes/", "u"), found("part/", "u")]
    );
    git(&repo, &["add", "notes", "part/a"]);
    git(&repo, &["commit", "-q", "-m", "theirs"]);
    let committed = ["notes/a", "notes/b", "notes/c", "notes"];
    assert_eq!(world.told(&repo, committed), [NO; 4]);
    write(&repo, "notes/a", "mine\n");
    write(&repo, "new", "mine\n");
    std::fs::rename(repo.join("new"), repo.join("notes/b")).unwrap();
    std::fs::remove_file(repo.join("notes/c")).unwrap();
    assert_eq!(
        world.told(&repo, committed),
        [SINCE, NOT_KNOWN, NOT_KNOWN, SINCE],
        "the record holds no content to find in a commit"
    );
    assert_eq!(
        world.told(&repo, ["part/a", "part/b", "part"]),
        [NO, UNTOUCHED, UNTOUCHED]
    );
    write(&repo, "part/a", "mine\n");
    write(&repo, "part/b", "mine\n");
    assert_eq!(world.told(&repo, ["part/a", "part/b", "part"]), [SINCE; 3]);
}

#[test]
fn a_file_kept_without_a_hash_is_no_longer_theirs_while_it_is_committed() {
    let world = World::new();
    let repo = world.repo();
    let point = |name: &str, target: &str| {
        let link = repo.join(name);
        if link.symlink_metadata().is_ok() {
            std::fs::remove_file(&link).unwrap();
        }
        std::os::unix::fs::symlink(target, link).unwrap();
    };
    point("old link", "first");
    point("left link", "first");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "links"]);
    for name in ["old link", "left link", "new link"] {
        point(name, "theirs");
    }
    world.starts("startup");
    git(&repo, &["add", "old link", "new link"]);
    git(&repo, &["commit", "-q", "-m", "theirs"]);
    let names = ["old link", "new link", "left link"];
    assert_eq!(world.told(&repo, names), [NO, NO, UNTOUCHED]);
    world.before_running(&repo, "ln -sf mine 'old link'");
    point("old link", "mine");
    point("new link", "mine");
    point("left link", "mine");
    assert_eq!(world.told(&repo, names), [SINCE; 3]);
}

#[test]
fn a_draft_changed_again_before_its_commit_is_theirs_once_the_session_edits_it() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "one", "draft\n");
    write(&repo, "two", "draft\n");
    world.starts("startup");
    write(&repo, "one", "finished\n");
    write(&repo, "two", "draft\nmine\n");
    git(&repo, &["commit", "-q", "-a", "-m", "both"]);
    world.after_running(&repo, "git commit -a -m both");
    assert_eq!(world.told(&repo, ["one", "two"]), [NO; 2]);
    write(&repo, "one", "finished\nmine\n");
    write(&repo, "two", "draft\nmine\nmore\n");
    assert_eq!(world.told(&repo, ["one", "two"]), [SINCE; 2]);
}

#[test]
fn a_file_committed_in_part_is_still_theirs() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "one", "part\n");
    git(&repo, &["add", "one"]);
    write(&repo, "one", "part\nrest\n");
    world.starts("startup");
    git(&repo, &["commit", "-q", "-m", "part"]);
    world.before_editing(&repo, &repo.join("one"));
    assert_eq!(world.told(&repo, ["one"]), [UNTOUCHED]);
    write(&repo, "one", "part\nrest\nmine\n");
    assert_eq!(world.told(&repo, ["one"]), [SINCE]);
}

#[test]
fn a_new_file_committed_in_part_is_still_theirs() {
    let world = World::new();
    let repo = world.repo();
    let names = ["new", "notes/new"];
    for name in names {
        write(&repo, name, "rest\n");
    }
    world.starts("startup");
    git(&repo, &["add", "-N", "new", "notes/new"]);
    let patch = "\
--- a/new
+++ b/new
@@ -0,0 +1 @@
+part
";
    write(&world.folder(""), "patch", patch);
    write(
        &world.folder(""),
        "notes patch",
        &patch.replace("/new", "/notes/new"),
    );
    git(&repo, &["apply", "--cached", "../patch", "../notes patch"]);
    git(&repo, &["commit", "-q", "-m", "part"]);
    assert_eq!(
        git(&repo, &["show", "HEAD:new", "HEAD:notes/new"]),
        "part\npart\n"
    );
    assert_eq!(world.told(&repo, names), [UNTOUCHED; 2]);
    write(&repo, "new", "rest\nmine\n");
    assert_eq!(world.told(&repo, ["new"]), [SINCE]);
}

#[test]
fn an_untracked_file_stays_theirs_when_later_commits_add_and_remove_its_path() {
    let world = World::new();
    let repo = world.repo();
    git(&repo, &["switch", "-q", "-c", "pulled"]);
    for name in ["new", "link", "notes/new", "named/new"] {
        write(&repo, name, "another's\n");
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "by accident"]);
    git(&repo, &["rm", "-q", "-r", "new", "link", "notes", "named"]);
    write(&repo, "named/kept", "another's\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "removed"]);
    git(&repo, &["switch", "-q", "main"]);
    for name in ["new", "notes/new", "named/new"] {
        write(&repo, name, "theirs\n");
    }
    std::os::unix::fs::symlink("theirs", repo.join("link")).unwrap();
    world.starts("startup");
    git(&repo, &["merge", "-q", "--ff-only", "pulled"]);
    assert_eq!(
        git(&repo, &["status", "--porcelain"]),
        "?? link\n?? named/new\n?? new\n?? notes/\n"
    );
    world.before_running(&repo, "make");
    let names = ["new", "link", "notes/new", "named/new", "notes"];
    assert_eq!(world.told(&repo, names), [UNTOUCHED; 5]);
    for name in ["new", "notes/new", "named/new"] {
        write(&repo, name, "theirs\nmine\n");
    }
    std::fs::remove_file(repo.join("link")).unwrap();
    std::os::unix::fs::symlink("mine", repo.join("link")).unwrap();
    assert_eq!(
        world.told(&repo, ["new", "link", "notes/new", "named/new"]),
        [SINCE; 4]
    );
}

#[test]
fn a_commit_counts_only_on_the_branch_that_holds_it() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "one", "theirs\n");
    world.starts("startup");
    git(&repo, &["switch", "-q", "-c", "draft"]);
    git(&repo, &["commit", "-q", "-a", "-m", "draft"]);
    write(&repo, "one", "mine\n");
    assert_eq!(world.told(&repo, ["one"]), [NO]);
    git(&repo, &["checkout", "-q", "one"]);
    git(&repo, &["switch", "-q", "main"]);
    world.before_editing(&repo, &repo.join("one"));
    write(&repo, "one", "mine\n");
    assert_eq!(world.told(&repo, ["one"]), [SINCE]);
}

#[test]
fn a_commit_made_before_the_record_does_not_count_when_it_joins_the_history_later() {
    let world = World::new();
    let repo = world.repo();
    git(&repo, &["switch", "-q", "-c", "older"]);
    for text in ["theirs\n", "first\n"] {
        write(&repo, "one", text);
        git_long_ago(&repo, &["commit", "-q", "-a", "-m", "tried"]);
    }
    git(&repo, &["switch", "-q", "main"]);
    write(&repo, "one", "theirs\n");
    world.starts("startup");
    git(&repo, &["switch", "-q", "older"]);
    assert_eq!(world.told(&repo, ["one"]), [UNTOUCHED]);
    write(&repo, "one", "theirs\nmine\n");
    assert_eq!(world.told(&repo, ["one"]), [SINCE]);
}

#[test]
fn a_change_whose_commit_was_undone_is_theirs_again() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "one", "theirs\n");
    std::fs::remove_file(repo.join("three")).unwrap();
    world.starts("startup");
    git(&repo, &["commit", "-q", "-a", "-m", "too early"]);
    world.after_running(&repo, "git commit -a -m 'too early'");
    let names = ["one", "three"];
    assert_eq!(world.told(&repo, names), [NO; 2]);
    git(&repo, &["reset", "-q", "HEAD~"]);
    world.before_editing(&repo, &repo.join("one"));
    assert_eq!(world.told(&repo, names), [UNTOUCHED; 2]);
    write(&repo, "one", "theirs\nmine\n");
    write(&repo, "three", "mine\n");
    assert_eq!(world.told(&repo, names), [SINCE; 2]);
}

#[test]
fn a_change_the_session_swept_into_a_commit_is_theirs_again_once_that_is_undone() {
    for undo in ["--mixed", "--soft"] {
        let world = World::new();
        let repo = world.repo();
        write(&repo, "one", "theirs\n");
        world.starts("startup");
        world.before_editing(&repo, &repo.join("one"));
        write(&repo, "one", "theirs\nmine\n");
        git(&repo, &["commit", "-q", "-a", "-m", "swept"]);
        world.after_running(&repo, "git commit -a -m swept");
        git(&repo, &["reset", "-q", undo, "HEAD~"]);
        world.after_running(&repo, "git reset HEAD~");
        assert_eq!(world.told(&repo, ["one"]), [SINCE], "{undo}");
    }
}

#[test]
fn an_untracked_file_that_git_now_ignores_is_still_theirs() {
    let world = World::new();
    let repo = world.repo();
    for name in ["draft", "notes/a"] {
        write(&repo, name, "theirs\n");
    }
    world.starts("startup");
    write(&repo, ".gitignore", "draft\nnotes/\n");
    let names = ["draft", "notes/a", "notes"];
    assert_eq!(world.told(&repo, names), [UNTOUCHED; 3]);
    write(&repo, "draft", "mine\n");
    write(&repo, "notes/a", "mine\n");
    assert_eq!(world.told(&repo, names), [SINCE; 3]);
}

#[test]
fn a_file_in_the_place_of_a_folder_that_held_their_files_is_not_said_to_be_new() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "notes/a", "theirs\n");
    write(&repo, "sub/four", "theirs\n");
    world.starts("startup");
    for name in ["notes", "sub"] {
        std::fs::remove_dir_all(repo.join(name)).unwrap();
        write(&repo, name, "mine\n");
    }
    assert_eq!(world.told(&repo, ["notes", "sub"]), [SINCE, NOT_KNOWN]);
}

#[test]
fn a_change_that_was_stashed_for_a_while_is_still_theirs() {
    let world = World::new();
    let repo = world.repo();
    let lines = |first: &str, last: &str| format!("{first}\n2\n3\n4\n5\n6\n7\n{last}\n");
    write(&repo, "one", &lines("1", "8"));
    git(&repo, &["commit", "-q", "-a", "-m", "lines"]);
    write(&repo, "one", &lines("theirs", "8"));
    world.starts("startup");
    git(&repo, &["stash", "-q"]);
    write(&repo, "one", &lines("1", "pulled"));
    git(&repo, &["commit", "-q", "-a", "-m", "pulled"]);
    world.before_running(&repo, "make");
    git(&repo, &["stash", "pop", "-q"]);
    world.before_running(&repo, "make");
    write(&repo, "one", &lines("theirs", "mine"));
    assert_eq!(world.told(&repo, ["one"]), [SINCE]);
}

#[test]
fn a_session_that_is_compacted_or_resumed_keeps_its_first_record() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "one", "theirs\n");
    world.starts("startup");
    write(&repo, "one", "mine\n");
    write(&repo, "two", "mine\n");
    world.hook(&repo, "SessionEnd", &json!({"reason": "other"}));
    for source in ["resume", "compact", "startup"] {
        world.starts(source);
        world.before_running(&repo, "make");
        assert_eq!(world.told(&repo, ["one", "two"]), [SINCE, NO], "{source}");
    }
    assert_eq!(world.found_in(&repo), [found("one", "h")]);
}

#[test]
fn an_untracked_folder_with_fifty_thousand_files_is_one_entry_found_in_under_a_second() {
    let world = World::new();
    let repo = world.repo();
    let many = repo.join("many");
    std::fs::create_dir(&many).unwrap();
    for number in 0..50_000 {
        std::fs::File::create(many.join(number.to_string())).unwrap();
    }
    let mut quickest = Duration::MAX;
    for session in ["a", "b", "c", "d", SESSION] {
        let start = json!({"source": "startup", "session_id": session});
        #[expect(
            clippy::disallowed_methods,
            reason = "the test measures how long the hook holds up its session"
        )]
        let began = Instant::now();
        world.hook(&repo, "SessionStart", &start);
        quickest = quickest.min(began.elapsed());
    }
    assert!(quickest < Duration::from_secs(1), "{quickest:?} at best");
    assert_eq!(world.found_in(&repo), [found("many/", "u")]);
    assert_eq!(world.told(&repo, ["many", "many/7"]), [UNTOUCHED; 2]);
    write(&many, "7", "mine\n");
    write(&many, "mine", "mine\n");
    assert_eq!(
        world.told(&repo, ["many", "many/7", "many/8", "many/mine"]),
        [SINCE, SINCE, UNTOUCHED, NOT_KNOWN]
    );
}

#[test]
fn with_no_start_heard_nothing_is_known_and_a_clean_checkout_is_a_record_of_nothing() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "one", "theirs\n");
    assert_eq!(world.told(&repo, ["one", "two"]), [NOT_KNOWN; 2]);
    world.before_running(&repo, "make");
    world.starts("resume");
    assert_eq!(world.told(&repo, ["one", "two"]), [NOT_KNOWN; 2]);
    assert_eq!(world.trees_looked_in(), Vec::<String>::new());

    let clean = World::new();
    clean.starts("startup");
    assert_eq!(clean.trees_looked_in(), [clean.repo().to_str().unwrap()]);
    assert_eq!(clean.found_in(&clean.repo()), []);
    write(&clean.repo(), "one", "mine\n");
    assert_eq!(clean.told(&clean.repo(), ["one", "two"]), [NO; 2]);
}

#[test]
fn a_checkout_with_no_commit_yet_is_looked_at_too() {
    let world = World::new();
    let repo = world.repo();
    git(&repo, &["checkout", "-q", "--orphan", "fresh"]);
    world.starts("startup");
    let names = ["one", "two"];
    assert_eq!(world.told(&repo, names), [UNTOUCHED; 2]);
    git(&repo, &["commit", "-q", "-m", "theirs", "--", "one"]);
    write(&repo, "one", "mine\n");
    assert_eq!(world.told(&repo, names), [NO, UNTOUCHED]);
}

#[test]
fn another_work_tree_is_looked_at_before_the_first_call_that_reaches_it() {
    let reaches: [fn(&World, &Path); 4] = [
        |world, side| world.before_editing(&world.repo(), &side.join("sub/new")),
        |world, _| world.before_running(&world.repo(), "cd ../side && echo mine > two"),
        |world, _| world.before_running(&world.repo(), "cd \"$HOME/side\" && echo mine > two"),
        |world, side| world.before_running(side, "echo mine > two"),
    ];
    for (nth, reach) in reaches.into_iter().enumerate() {
        let world = World::new();
        let side = world.with_another_tree();
        write(&side, "one", "theirs\n");
        world.starts("startup");
        world.before_running(&world.repo(), "make");
        assert_eq!(world.trees_looked_in(), [world.repo().to_str().unwrap()]);
        reach(&world, &side);
        write(&side, "two", "mine\n");
        world.before_running(&side, "make");
        assert_eq!(
            world.told(&side, ["one", "two"]),
            [UNTOUCHED, NO],
            "reached in way {nth}"
        );
    }
}

#[test]
fn a_work_tree_first_seen_after_a_call_is_not_known_also_when_the_call_made_it() {
    for edits in [false, true] {
        let world = World::new();
        world.starts("startup");
        let command = "git worktree add -q -b side ../side && cd ../side && make";
        world.before_running(&world.repo(), command);
        let side = world.with_another_tree();
        if edits {
            write(&side, "one", "mine\n");
        }
        world.after_running(&side, command);
        write(&side, "two", "mine\n");
        world.before_running(&side, "make");
        assert_eq!(world.told(&side, ["one", "two"]), [NOT_KNOWN; 2]);
        assert_eq!(world.trees_looked_in(), [world.repo().to_str().unwrap()]);
    }
}

const HIDDEN_AND_BROUGHT_BACK: [(&[&str], &[&str]); 2] = [
    (&["stash", "-q"], &["stash", "pop", "-q"]),
    (
        &["commit", "-q", "-a", "-m", "wip"],
        &["reset", "-q", "HEAD~"],
    ),
];

#[test]
fn a_change_hidden_by_the_call_that_first_went_to_its_tree_is_not_said_to_be_new() {
    for (hide, bring_back) in HIDDEN_AND_BROUGHT_BACK {
        let world = World::new();
        let side = world.with_another_tree();
        write(&side, "one", "theirs\n");
        world.starts("startup");
        let hides = format!("cd \"$TREE\" && git {}", hide.join(" "));
        world.before_running(&world.repo(), &hides);
        git(&side, hide);
        world.after_running(&side, &hides);
        assert_eq!(world.told(&side, ["one"]), [NOT_KNOWN], "{hides}");
        let brings_back = format!("git {}", bring_back.join(" "));
        world.before_running(&side, &brings_back);
        git(&side, bring_back);
        world.after_running(&side, &brings_back);
        world.before_editing(&side, &side.join("one"));
        write(&side, "one", "theirs\nmine\n");
        assert_eq!(world.told(&side, ["one"]), [NOT_KNOWN], "{hides}");
    }
}

#[test]
fn a_change_hidden_by_a_call_that_came_back_is_not_said_to_be_new() {
    for (hide, bring_back) in HIDDEN_AND_BROUGHT_BACK {
        let world = World::new();
        let side = world.with_another_tree();
        write(&side, "one", "theirs\n");
        world.starts("startup");
        world.before_running(&world.repo(), "./tidy");
        git(&side, hide);
        world.after_running(&world.repo(), "./tidy");
        write(&side, "two", "theirs\n");
        world.before_running(&side, "make");
        assert_eq!(world.found_in(&side), [found("two", "h")]);
        git(&side, bring_back);
        write(&side, "one", "theirs\nmine\n");
        assert_eq!(
            world.told(&side, ["one", "two"]),
            [NOT_KNOWN, UNTOUCHED],
            "{hide:?}"
        );
    }
}

#[test]
fn a_staged_change_hidden_by_moving_head_alone_is_not_said_to_be_new() {
    let commit: &[&str] = &["commit", "-q", "-m", "wip"];
    let hides: [(&str, &[&str]); 4] = [
        ("true", commit),
        ("false", commit),
        ("true", &["reset", "-q", "--soft", "kept"]),
        ("true", &["symbolic-ref", "HEAD", "refs/heads/kept"]),
    ];
    for (keeps_a_log, hide) in hides {
        let world = World::new();
        git(
            &world.repo(),
            &["config", "core.logAllRefUpdates", keeps_a_log],
        );
        let side = world.with_another_tree();
        write(&side, "one", "theirs\n");
        git(&side, &["commit", "-q", "-a", "-m", "draft"]);
        git(&side, &["branch", "kept"]);
        git(&side, &["reset", "-q", "--soft", "HEAD~"]);
        world.starts("startup");
        world.before_running(&world.repo(), "./tidy");
        let index = world.repo().join(".git/worktrees/side/index");
        let written = || index.metadata().unwrap().modified().unwrap();
        let written_before = written();
        git(&side, hide);
        assert_eq!(written(), written_before, "{hide:?} left the index alone");
        world.after_running(&world.repo(), "./tidy");
        world.before_running(&side, "make");
        assert_eq!(world.found_in(&side), []);
        git(&side, &["reset", "-q", "HEAD~"]);
        write(&side, "one", "theirs\nmine\n");
        assert_eq!(
            world.told(&side, ["one"]),
            [NOT_KNOWN],
            "{hide:?} with core.logAllRefUpdates={keeps_a_log}"
        );
    }
}

#[test]
fn a_tree_of_another_repository_and_a_lanes_session_get_no_record() {
    let world = World::new();
    let other = World::new();
    world.with_another_tree();
    world.starts("startup");
    world.before_editing(&world.repo(), &other.repo().join("one"));
    world.before_running(&other.repo(), "make");
    assert_eq!(world.trees_looked_in(), [world.repo().to_str().unwrap()]);
    assert_eq!(world.told(&other.repo(), ["one"]), [NOT_KNOWN]);

    let mut hook = other.command(&["hook", "claude-code"]);
    hook.env("WF_UNIT", "7")
        .env("WF_ATTEMPT", "1")
        .env("WF_EFFECT", "9");
    let start = json!({"source": "startup"});
    let output = other.hook_of(hook, &other.repo(), "SessionStart", &start);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(other.told(&other.repo(), ["one"]), [NOT_KNOWN]);
}

#[test]
fn a_look_the_locked_state_could_not_take_is_kept_at_the_next_call_as_it_was() {
    let world = World::new();
    let repo = world.repo();
    write(&repo, "one", "theirs\n");
    let mut locked = world.sql("state.db");
    let writer = locked
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let start = json!({"source": "startup"});
    let hook = world.command(&["hook", "claude-code"]);
    let output = world.hook_of(hook, &repo, "SessionStart", &start);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(world.failures().len(), 1, "{:?}", world.failures());
    drop(writer);
    write(&repo, "two", "mine\n");
    assert_eq!(world.told(&repo, ["one", "two"]), [NOT_KNOWN; 2]);
    let call = json!({"tool_name": "Bash", "tool_input": {"command": "make"}});
    let hook = world.command(&["hook", "claude-code"]);
    world.hook_of(hook, &repo, "PreToolUse", &call);
    assert_eq!(world.failures().len(), 1, "{:?}", world.failures());
    assert_eq!(world.found_in(&repo), [found("one", "h")]);
    assert_eq!(world.told(&repo, ["one", "two"]), [UNTOUCHED, NO]);
}

#[test]
fn a_look_that_failed_is_never_made_again_since_the_session_has_worked_by_then() {
    let world = World::new();
    let repo = world.repo();
    let index = repo.join(".git/index");
    let whole = std::fs::read(&index).unwrap();
    std::fs::write(&index, "no index").unwrap();
    let start = json!({"source": "startup"});
    let hook = world.command(&["hook", "claude-code"]);
    world.hook_of(hook, &repo, "SessionStart", &start);
    assert_eq!(world.failures().len(), 1, "{:?}", world.failures());
    std::fs::write(&index, whole).unwrap();
    write(&repo, "one", "mine\n");
    let call = json!({"tool_name": "Bash", "tool_input": {"command": "make"}});
    for (event, fields) in [("PreToolUse", &call), ("SessionStart", &start)] {
        let hook = world.command(&["hook", "claude-code"]);
        world.hook_of(hook, &repo, event, fields);
    }
    assert_eq!(world.failures().len(), 1, "{:?}", world.failures());
    assert_eq!(world.told(&repo, ["one"]), [NOT_KNOWN]);
}
