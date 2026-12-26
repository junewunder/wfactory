mod deleted;

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use test_services::MadeOnce;
use wf::report::shell::{Variables, everything_ran};

use super::*;
use crate::git::answers::Answers;
use crate::git::{MadeFolder, write_settings};
use crate::kept::{KEPT_FOR, drop_old, drop_one, list, restore};

const RAW: &[u8] = b"line\r\nnot utf-8 \xff\0end";

struct Fixture {
    folder: MadeFolder,
    answers: Answers,
}

fn now() -> Timestamp {
    Timestamp::from_second(1_900_000_000).unwrap()
}

impl Fixture {
    fn at_folder(folder: MadeFolder) -> Fixture {
        Fixture {
            folder,
            answers: Answers::default(),
        }
    }

    fn copy_of(made_once: &MadeOnce, make: impl FnOnce(&Fixture)) -> Fixture {
        Fixture::at_folder(MadeFolder::copy_of(made_once, |folder| {
            make(&Fixture::at_folder(folder));
        }))
    }

    fn new() -> Fixture {
        static MADE: MadeOnce = MadeOnce::new();
        Fixture::copy_of(&MADE, Fixture::commits_first)
    }

    fn beside_another() -> Fixture {
        static MADE: MadeOnce = MadeOnce::new();
        Fixture::copy_of(&MADE, |fixture| {
            fixture.commits_first();
            fixture.commits_first_in("b");
        })
    }

    fn dirty_beside_another() -> Fixture {
        let fixture = Fixture::beside_another();
        fixture.stages_and_changes();
        fixture.permit("run.sh", 0o755);
        fixture
    }

    fn commits_first(&self) {
        self.commits_first_in("a");
    }

    fn commits_first_in(&self, name: &str) {
        std::fs::create_dir(self.folder.path().join(name)).unwrap();
        self.git_in(name, &["init", "-q", "-b", "main"]);
        write_settings(
            &self.folder.path().join(name),
            &[
                ("user.name", "test"),
                ("user.email", "test@localhost"),
                ("commit.gpgSign", "false"),
                ("core.excludesFile", "/dev/null"),
                ("core.autocrlf", "false"),
            ],
        );
        for file in ["both", "staged", "unstaged", "run.sh"] {
            self.write_in(name, file, b"committed");
        }
        self.write_in(name, ".gitignore", b"*.log\nout/\n");
        self.git_in(name, &["add", "-A"]);
        self.git_in(name, &["commit", "-q", "-m", "first"]);
    }

    fn dirty() -> Fixture {
        static MADE: MadeOnce = MadeOnce::new();
        let fixture = Fixture::copy_of(&MADE, |fixture| {
            fixture.commits_first();
            fixture.stages_and_changes();
        });
        fixture.permit("run.sh", 0o755);
        fixture
    }

    fn stages_and_changes(&self) {
        let fixture = self;
        fixture.write("staged", b"staged");
        fixture.write("both", b"both, staged");
        fixture.write("new/staged", b"new");
        fixture.git(&["add", "-A"]);
        fixture.write("both", b"both, unstaged");
        fixture.write("unstaged", RAW);
        fixture.write("run.sh", b"#!/bin/sh\n");
    }

    fn with_untracked() -> Fixture {
        static MADE: MadeOnce = MadeOnce::new();
        let fixture = Fixture::copy_of(&MADE, |fixture| {
            fixture.commits_first();
            fixture.leaves_files_untracked();
        });
        fixture.permit("deep/er/tool", 0o755);
        fixture
    }

    fn leaves_files_untracked(&self) {
        let fixture = self;
        fixture.write("loose", RAW);
        fixture.write("odd\n\"name\"", b"odd");
        fixture.write("\"quoted", b"quoted");
        fixture.write(":(glob)magic", b"magic");
        fixture.write("deep/er/tool", b"#!/bin/sh\n");
        fixture.write("secret", b"secret");
        fixture.permit("secret", 0o600);
        std::os::unix::fs::symlink("nowhere", fixture.at("link")).unwrap();
    }

    fn top(&self, name: &str) -> PathBuf {
        self.folder.path().canonicalize().unwrap().join(name)
    }

    fn at(&self, path: &str) -> PathBuf {
        self.top("a").join(path)
    }

    fn write_in(&self, name: &str, path: &str, bytes: &[u8]) {
        let path = self.top(name).join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn write(&self, path: &str, bytes: &[u8]) {
        self.write_in("a", path, bytes);
    }

    fn read(&self, path: &str) -> Vec<u8> {
        std::fs::read(self.at(path)).unwrap()
    }

    fn permit(&self, path: &str, bits: u32) {
        let permissions = std::fs::Permissions::from_mode(bits);
        std::fs::set_permissions(self.at(path), permissions).unwrap();
    }

    fn git_in(&self, name: &str, args: &[&str]) -> String {
        let mut command = Command::new("git");
        for variable in proof::POINTS_GIT_ELSEWHERE {
            command.env_remove(variable);
        }
        let output = command
            .args(args)
            .current_dir(self.top(name))
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_in("a", args)
    }

    fn status(&self) -> String {
        self.git(&["status", "--porcelain", "-z", "--untracked-files=all"])
    }

    fn asks(&self, command: &str) -> Option<Found> {
        self.call(command).answer().unwrap()
    }

    fn says_with_no_copy(&self, command: &str) -> Option<Found> {
        let answers = || self.call(command).answer().unwrap();
        self.answers
            .handed_in_while_nothing_changes_in(self.folder.path(), answers)
    }

    #[track_caller]
    fn passes(&self, command: &str) {
        assert_eq!(self.says_with_no_copy(command), None, "{command}");
    }

    #[track_caller]
    fn loses(&self, command: &str) -> Losses {
        let judges = || self.call(command).judged().unwrap();
        let judged = self
            .answers
            .handed_in_while_nothing_changes_in(self.folder.path(), judges);
        match judged {
            Judged::Loses(losses) => losses,
            Judged::TooLarge(refused) => panic!("{command}: {refused:?}"),
        }
    }

    #[track_caller]
    fn would_copy(&self, command: &str) -> BTreeMap<String, Vec<PathBuf>> {
        let losses = self.loses(command);
        assert_eq!(losses.not_judged, [], "{command}");
        let name_of = |top: &Path| {
            let name = top.strip_prefix(self.top("")).unwrap();
            name.to_str().unwrap().to_owned()
        };
        losses
            .in_checkouts
            .iter()
            .map(|(top, here)| (name_of(top), here.files_to_copy().into_iter().collect()))
            .filter(|(_, files): &(_, Vec<_>)| !files.is_empty())
            .collect()
    }

    fn call(&self, command: &str) -> Call {
        Call {
            ran: everything_ran(&pipelines(command), Variables::new()),
            folder: self.top("a"),
            session: String::from("s1"),
            command: command.to_owned(),
            with_scripts: command.to_owned(),
            goes_into_a_script: false,
            only_judges: false,
            most_untracked: MOST_UNTRACKED_BYTES,
            now: now(),
        }
    }

    fn told(&self, command: &str) -> String {
        let found = self.asks(command).unwrap();
        assert_eq!(found.answer, Answer::Warn, "{found:?}");
        let told = format!("{} {}", found.advice.reason, found.advice.instead);
        assert_eq!(told.lines().count(), 1, "{told}");
        told
    }

    fn copies(&self, name: &str) -> Vec<kept::Copy> {
        list(&self.top(name)).unwrap()
    }

    fn restores(&self, only: &[&str]) -> anyhow::Result<Vec<PathBuf>> {
        let only: Vec<PathBuf> = only.iter().map(PathBuf::from).collect();
        restore(&self.top("a"), self.copies("a").last().unwrap(), &only)
    }
}

fn files(checkout: &str, names: &[&str]) -> BTreeMap<String, Vec<PathBuf>> {
    let names = names.iter().map(PathBuf::from).collect();
    [(checkout.to_owned(), names)].into()
}

const LEFT_DIRTY: [&str; 5] = ["both", "new/staged", "run.sh", "staged", "unstaged"];

#[test]
fn a_hard_reset_can_be_taken_back_with_staged_and_unstaged_content_and_the_executable_bit() {
    let fixture = Fixture::dirty();
    let before = fixture.status();
    let staged = fixture.git(&["diff", "--cached"]);
    let told = fixture.told("git reset --hard");
    let copies = fixture.copies("a");
    assert_eq!(copies.len(), 1);
    assert!(
        told.contains("copied 5 uncommitted files")
            && told.contains(&format!("kept restore {} --checkout", copies[0].id)),
        "{told}"
    );
    fixture.git(&["reset", "-q", "--hard"]);
    assert_eq!(fixture.status(), "");
    fixture.restores(&[]).unwrap();
    assert_eq!(fixture.status(), before);
    assert_eq!(fixture.git(&["diff", "--cached"]), staged);
    assert_eq!(fixture.read("unstaged"), RAW);
    assert_eq!(fixture.read("both"), b"both, unstaged");
    assert_eq!(fixture.git(&["show", ":both"]), "both, staged");
    assert_eq!(fixture.read("new/staged"), b"new");
    let run = fixture.at("run.sh").metadata().unwrap();
    assert_eq!(run.permissions().mode() & 0o777, 0o755);
}

#[test]
fn a_clean_can_be_taken_back_byte_for_byte_whatever_the_files_are_called() {
    let fixture = Fixture::with_untracked();
    let before = fixture.status();
    fixture.told("git clean -fd");
    fixture.git(&["clean", "-q", "-fd"]);
    assert_eq!(fixture.status(), "");
    fixture.restores(&[]).unwrap();
    assert_eq!(fixture.status(), before);
    assert_eq!(fixture.read("loose"), RAW);
    assert_eq!(fixture.read("odd\n\"name\""), b"odd");
    assert_eq!(fixture.read("\"quoted"), b"quoted");
    assert_eq!(fixture.read(":(glob)magic"), b"magic");
    let link = fixture.at("link").read_link().unwrap();
    assert_eq!(link, Path::new("nowhere"));
    for (file, bits) in [("deep/er/tool", 0o755), ("secret", 0o600)] {
        let metadata = fixture.at(file).metadata().unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, bits, "{file}");
    }
}

#[test]
fn a_filter_or_a_line_ending_setting_changes_no_byte_of_a_copy() {
    let fixture = Fixture::new();
    fixture.write(".gitattributes", b"* text=auto eol=lf\n*.up filter=up\n");
    fixture.git(&["config", "filter.up.clean", "tr a-z A-Z"]);
    fixture.git(&["config", "filter.up.smudge", "tr A-Z a-z"]);
    fixture.write("crlf", b"one\r\ntwo\r\n");
    fixture.write("Mixed.up", b"MiXeD");
    fixture.told("git clean -fd");
    fixture.git(&["clean", "-q", "-fd"]);
    fixture.restores(&[]).unwrap();
    assert_eq!(fixture.read("crlf"), b"one\r\ntwo\r\n");
    assert_eq!(fixture.read("Mixed.up"), b"MiXeD");
}

#[test]
fn a_clean_checkout_gets_no_copy_and_no_word() {
    let fixture = Fixture::new();
    fixture.write("run.log", b"ignored");
    for command in [
        "git reset --hard",
        "git checkout .",
        "git checkout main",
        "git checkout $BRANCH",
        "git restore .",
        "git clean -fd",
        "git clean -fdx",
    ] {
        fixture.passes(command);
    }
    assert_eq!(fixture.copies("a"), []);
}

#[test]
fn a_call_that_discards_nothing_gets_no_copy_in_a_dirty_checkout() {
    let fixture = Fixture::dirty();
    fixture.git(&["branch", "other"]);
    fixture.write("loose", b"untracked");
    for command in [
        "git checkout other",
        "git clean -n",
        "git clean -nd \"$DIR\"",
        "git clean -fd --dry-run $DIR",
        "git clean -e name -n \"$DIR\"",
        "git rm -rfn \"$DIR\"",
        "git reset",
        "git restore --staged .",
        "git checkout -b new $BASE",
        "git add -A && git checkout other",
    ] {
        fixture.passes(command);
    }
    assert_eq!(fixture.copies("a"), []);
}

#[test]
fn status_index_and_stash_are_the_same_after_a_copy() {
    let fixture = Fixture::dirty();
    fixture.git(&["stash", "push", "-q", "--", "staged"]);
    fixture.write("loose", b"untracked");
    let seen = || {
        let index = std::fs::read(fixture.at(".git/index")).unwrap();
        (fixture.git(&["stash", "list"]), index)
    };
    let status = fixture.status();
    let before = seen();
    assert!(!before.0.is_empty());
    fixture.told("git reset --hard && git clean -fd");
    assert_eq!(seen(), before);
    assert_eq!(fixture.status(), status);
    assert_eq!(fixture.copies("a").len(), 1);
}

#[test]
fn the_copy_is_of_the_checkout_the_command_acts_in() {
    let fixture = Fixture::dirty_beside_another();
    fixture.write_in("b", "deep/file", b"untracked");
    fixture.write_in("b", "unstaged", b"in b");
    for command in [
        "cd ../b && git checkout .",
        "git -C ../b checkout .",
        "cd ../b/deep && git checkout ..",
        "cd ../b/deep && cd $(git rev-parse --show-toplevel) && git checkout .",
    ] {
        assert_eq!(
            fixture.would_copy(command),
            files("b", &["unstaged"]),
            "{command}"
        );
    }
    fixture.told("cd ../b && git checkout .");
    assert_eq!(fixture.copies("a"), []);
    let copies = fixture.copies("b");
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].files, [Path::new("unstaged")]);
    assert_eq!(
        copies[0].before.checkout,
        fixture.top("b").to_string_lossy()
    );
}

#[test]
fn a_folder_left_again_in_a_subshell_leaves_no_checkout_uncopied() {
    let fixture = Fixture::dirty_beside_another();
    for command in [
        "(cd ../b && git status); git checkout .",
        "bash -c 'cd ../b'; git checkout .",
        "cd ../b; cd -; git checkout .",
        "(cd $SOMEWHERE && git status); git checkout .",
    ] {
        let unstaged = files("a", &["both", "run.sh", "unstaged"]);
        assert_eq!(fixture.would_copy(command), unstaged, "{command}");
    }
}

#[test]
fn a_relative_folder_is_looked_up_from_every_folder_the_shell_may_be_back_in() {
    let fixture = Fixture::dirty_beside_another();
    fixture.write_in("b", "unstaged", b"in b");
    for command in [
        "cd ..; (cd b && git checkout .); (cd a && git checkout .)",
        "cd ..; cd b; git checkout .; cd -; cd a && git checkout .",
    ] {
        let copied = fixture.would_copy(command);
        assert_eq!(copied.keys().collect::<Vec<_>>(), ["a", "b"], "{command}");
    }
}

#[test]
fn an_unknown_folder_stays_possible_after_a_subshell_went_to_a_known_one() {
    let fixture = Fixture::dirty_beside_another();
    let b = fixture.top("b");
    let told = fixture.told(&format!(
        "cd $SOMEWHERE; (cd {} && git status); git reset --hard",
        b.display()
    ));
    assert!(told.contains("made no copy"), "{told}");
}

#[test]
fn a_checkout_the_text_does_not_name_is_told_to_have_no_copy() {
    let fixture = Fixture::dirty_beside_another();
    for command in [
        "cd \"$SOMEWHERE\" && git reset --hard",
        "git -C $SOMEWHERE reset --hard",
        "at='-C ../b'; git $at reset --hard",
    ] {
        let told = fixture.told(command);
        assert!(told.contains("made no copy"), "{told}");
    }
    assert_eq!(fixture.asks("cd $SOMEWHERE && git checkout main"), None);
    assert_eq!(fixture.copies("a"), []);
}

#[test]
fn a_path_only_the_shell_knows_gets_every_uncommitted_change_copied() {
    let fixture = Fixture::dirty();
    fixture.told("for f in unstaged both; do git checkout -- $f; done");
    let files = &fixture.copies("a")[0].files;
    assert!(files.contains(&PathBuf::from("unstaged")), "{files:?}");
    assert!(files.contains(&PathBuf::from("both")), "{files:?}");
}

#[test]
fn a_command_only_sh_splits_into_words_gets_its_copy() {
    let fixture = Fixture::dirty();
    fixture.told("undo='reset --hard'; git $undo");
    assert_eq!(fixture.copies("a").len(), 1);
}

#[test]
fn a_command_in_parentheses_right_after_a_keyword_gets_its_copy() {
    let fixture = Fixture::dirty();
    for command in [
        "!(git reset --hard)",
        "if !(git reset --hard); then echo no; fi",
        "((git reset --hard) || true)",
    ] {
        assert_eq!(
            fixture.would_copy(command),
            files("a", &LEFT_DIRTY),
            "{command}"
        );
    }
}

#[test]
fn a_command_on_the_line_after_a_left_shift_gets_its_copy() {
    let fixture = Fixture::dirty();
    fixture.told("((n = 1 << 2))\ngit reset --hard");
    assert_eq!(fixture.copies("a").len(), 1);
}

#[test]
fn a_file_staged_or_unstaged_by_a_name_only_the_shell_knows_is_in_the_copy() {
    let fixture = Fixture::new();
    fixture.write("loose", RAW);
    for command in [
        "git add \"$f\" && git reset --hard",
        "for f in loose; do git add $f; done; git reset --hard",
        "for f in loose; do git reset --hard; git add loose; done",
        "undo() { git reset --hard; }; git add loose; undo",
        "f='loose other'; git add $f; git reset --hard",
        "git add --chmod=+x loose && git reset --hard",
    ] {
        assert_eq!(
            fixture.would_copy(command),
            files("a", &["loose"]),
            "{command}"
        );
    }
    let fixture = Fixture::new();
    fixture.write("new", RAW);
    fixture.git(&["add", "new"]);
    for command in [
        "git reset \"$f\" && git clean -fd",
        "git restore --staged \"$f\" && git clean -fd",
    ] {
        assert_eq!(
            fixture.would_copy(command),
            files("a", &["new"]),
            "{command}"
        );
    }
}

#[test]
fn an_ignored_file_staged_by_a_name_only_the_shell_knows_is_told_to_have_no_copy() {
    let fixture = Fixture::new();
    let command = "git add -f \"$f\" && git reset --hard";
    assert_eq!(fixture.asks(command), None);
    fixture.write("run.log", b"ignored");
    let told = fixture.told(command);
    assert!(told.contains("may stage ignored files first"), "{told}");
}

#[test]
fn a_file_staged_only_after_the_discarding_command_is_not_copied() {
    let fixture = Fixture::new();
    fixture.write("loose", RAW);
    for command in [
        "git reset --hard && git add -A",
        "git checkout -- both && git add \"$f\"",
    ] {
        fixture.passes(command);
    }
    assert_eq!(fixture.copies("a"), []);
}

#[test]
fn a_file_the_same_command_stages_before_a_reset_is_in_the_copy() {
    let fixture = Fixture::new();
    fixture.write("loose", RAW);
    let told = fixture.told("git add -A && git reset --hard");
    assert!(told.contains("copied 1 uncommitted file "), "{told}");
    fixture.git(&["add", "-A"]);
    fixture.git(&["reset", "-q", "--hard"]);
    fixture.restores(&[]).unwrap();
    assert_eq!(fixture.read("loose"), RAW);
}

#[test]
fn an_ignored_file_and_a_repository_inside_are_named_and_not_copied() {
    let fixture = Fixture::with_untracked();
    fixture.write("out/x/y", b"ignored");
    std::fs::create_dir(fixture.at("out/.git")).unwrap();
    fixture.write("run.log", b"ignored");
    fixture.write("inner/file", b"in a repository of its own");
    fixture.git(&["init", "-q", "inner"]);
    let told = fixture.told("git clean -ffdx");
    for named in ["inner/.git/", "out/ (ignored)", "run.log (ignored)"] {
        assert!(told.contains(named), "{told}");
    }
    let files = &fixture.copies("a")[0].files;
    assert!(files.contains(&PathBuf::from("inner/file")), "{files:?}");
    let left_out = |file: &PathBuf| file.starts_with("out") || file.ends_with("run.log");
    assert!(!files.iter().any(left_out), "{files:?}");
}

#[test]
fn a_clean_of_a_path_only_the_shell_knows_names_what_is_not_in_the_copy() {
    let fixture = Fixture::with_untracked();
    fixture.write("out/x/y", b"ignored");
    fixture.write("inner/file", b"in a repository of its own");
    fixture.git(&["init", "-q", "inner"]);
    for (command, names_ignored, removes_the_repository) in [
        ("git clean -fd \"$DIR\"", false, false),
        ("git clean -fdx \"$DIR\"", true, false),
        ("git clean -fX \"$DIR\"", true, false),
        ("git clean -ffd \"$DIR\"", false, true),
        ("git clean --force --force -d \"$DIR\"", false, true),
        ("git clean $FLAGS", true, true),
    ] {
        let losses = fixture.loses(command);
        let here = &losses.in_checkouts[&fixture.top("a")];
        let named = here.ignored.join(", ");
        assert_eq!(named.contains("out/ (ignored)"), names_ignored, "{command}");
        let files = here.files_to_copy();
        assert!(files.contains(Path::new("loose")), "{command}");
        assert_eq!(
            files.contains(Path::new("inner/file")),
            removes_the_repository,
            "{command}"
        );
    }
    let told = fixture.told("git clean $FLAGS");
    for named in ["out/ (ignored)", "inner/.git/"] {
        assert!(told.contains(named), "{told}");
    }
    let copied = &fixture.copies("a")[0].files;
    assert!(copied.contains(&PathBuf::from("inner/file")), "{copied:?}");
}

#[test]
fn a_large_untracked_file_staged_before_a_reset_is_refused_too() {
    let fixture = Fixture::new();
    fixture.write("large.bin", &[0; 1001]);
    let asks = |command: &str| {
        let call = Call {
            most_untracked: 1000,
            ..fixture.call(command)
        };
        call.answer().unwrap()
    };
    for command in [
        "git add -A && git reset --hard",
        "git add \"$f\" && git reset --hard",
    ] {
        let refused = asks(command).unwrap();
        assert_eq!(refused.answer, Answer::Refuse, "{command}");
        let reason = &refused.advice.reason;
        assert!(reason.contains("The largest: large.bin"), "{reason}");
    }
    assert_eq!(asks("git reset --hard && git add -A"), None);
    assert_eq!(fixture.copies("a"), []);
    fixture.git(&["add", "large.bin"]);
    let copied = asks("git reset --hard").unwrap();
    assert_eq!(copied.answer, Answer::Warn, "{copied:?}");
    assert_eq!(
        fixture.copies("a")[0].files,
        [Path::new("large.bin")],
        "one that is staged is never refused"
    );
}

#[test]
fn a_dry_run_is_never_refused_and_an_excluded_name_is_not_read_as_one() {
    let fixture = Fixture::new();
    let large = std::fs::File::create(fixture.at("large.bin")).unwrap();
    large.set_len(MOST_UNTRACKED_BYTES + 1).unwrap();
    for command in ["git clean -nd \"$DIR\"", "git clean --dry-run -d \"$DIR\""] {
        fixture.passes(command);
    }
    for command in [
        "git clean -fd \"$DIR\"",
        "git clean -fd -ename \"$DIR\"",
        "git clean -fde -n \"$DIR\"",
        "git clean -fd --exclude -n \"$DIR\"",
        "git clean -fd -$name",
        "git clean -n --no-dry-run -fd \"$DIR\"",
    ] {
        let refused = fixture.says_with_no_copy(command).unwrap();
        assert_eq!(refused.answer, Answer::Refuse, "{command}");
    }
}

fn with_notes_only_an_older_commit_tracks() -> Fixture {
    static MADE: MadeOnce = MadeOnce::new();
    Fixture::copy_of(&MADE, |fixture| {
        fixture.commits_first();
        only_an_older_commit_tracks_notes(fixture);
    })
}

fn only_an_older_commit_tracks_notes(fixture: &Fixture) {
    fixture.write("notes", b"old");
    fixture.git(&["add", "notes"]);
    fixture.git(&["commit", "-q", "-m", "notes"]);
    fixture.git(&["tag", "old"]);
    fixture.git(&["rm", "-q", "notes"]);
    fixture.git(&["commit", "-q", "-m", "no notes"]);
    fixture.write("notes", RAW);
}

#[test]
fn an_untracked_file_a_revision_only_the_shell_knows_may_overwrite_is_in_the_copy() {
    let fixture = with_notes_only_an_older_commit_tracks();
    for command in [
        "git reset --hard \"$BASE\"",
        "BASE=$(git merge-base main HEAD); git reset --hard $BASE",
        "git fetch && git reset --hard origin/new",
        "git checkout -f \"$BASE\"",
        "git checkout \"$BASE\" -- notes",
        "git checkout \"$BASE\" notes",
        "git checkout old -- \"$f\"",
        "git switch --discard-changes \"$BASE\"",
        "git restore --source=\"$BASE\" notes",
        "git restore -s \"$BASE\" notes",
    ] {
        assert_eq!(
            fixture.would_copy(command),
            files("a", &["notes"]),
            "{command}"
        );
    }
    fixture.told("git reset --hard \"$BASE\"");
    fixture.git(&["reset", "-q", "--hard", "old"]);
    assert_eq!(fixture.read("notes"), b"old");
    fixture.restores(&[]).unwrap();
    assert_eq!(fixture.read("notes"), RAW);
}

#[test]
fn an_untracked_file_is_not_copied_when_the_command_reads_the_index_or_head() {
    let fixture = with_notes_only_an_older_commit_tracks();
    fixture.write("run.log", b"ignored");
    for command in [
        "git checkout -- \"$f\"",
        "git checkout -f -- \"$f\"",
        "git checkout HEAD -- \"$f\"",
        "git checkout \"$BRANCH\"",
        "git restore \"$f\"",
    ] {
        fixture.passes(command);
    }
}

fn with_notes_only_the_next_fetch_brings() -> Fixture {
    static MADE: MadeOnce = MadeOnce::new();
    Fixture::copy_of(&MADE, |fixture| {
        fixture.commits_first();
        fixture.commits_first_in("b");
        only_the_next_fetch_brings_notes(fixture);
    })
}

fn only_the_next_fetch_brings_notes(fixture: &Fixture) {
    let remote = fixture.top("b");
    fixture.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    fixture.git(&["fetch", "-q"]);
    fixture.write_in("b", "notes", b"theirs");
    fixture.git_in("b", &["add", "notes"]);
    fixture.git_in("b", &["commit", "-q", "-m", "notes"]);
    fixture.write("notes", RAW);
}

#[test]
fn an_untracked_file_a_fetch_in_the_same_call_may_make_a_reset_overwrite_is_in_the_copy() {
    let fixture = with_notes_only_the_next_fetch_brings();
    for command in [
        "git fetch && git reset --hard origin/main",
        "git fetch -q origin main; git reset --hard FETCH_HEAD",
        "git pull; git reset --hard origin/main",
        "git remote -v update && git reset --hard origin/main",
        "git fetch && git checkout -f origin/main",
        "git fetch && git checkout origin/main -- notes",
        "git fetch && git checkout origin/main both",
        "git fetch && git switch --discard-changes --detach origin/main",
        "f() { git reset --hard origin/main; }; git fetch && f",
    ] {
        assert_eq!(
            fixture.would_copy(command),
            files("a", &["notes"]),
            "{command}"
        );
    }
    fixture.told("git fetch && git reset --hard origin/main");
    fixture.git(&["fetch", "-q"]);
    fixture.git(&["reset", "-q", "--hard", "origin/main"]);
    assert_eq!(fixture.read("notes"), b"theirs");
    fixture.restores(&[]).unwrap();
    assert_eq!(fixture.read("notes"), RAW);
}

#[test]
fn an_untracked_file_is_not_copied_when_no_fetch_comes_before_a_reset_to_a_known_revision() {
    let fixture = with_notes_only_the_next_fetch_brings();
    for command in [
        "git reset --hard origin/main",
        "git remote -v && git reset --hard origin/main",
        "git reset --hard origin/main && git fetch",
        "git fetch && git reset --hard",
        "git fetch && git checkout origin/main",
        "git fetch && git checkout -b fix origin/main",
    ] {
        fixture.passes(command);
    }
}

#[test]
fn what_an_unknown_revision_may_overwrite_and_no_copy_holds_is_told() {
    let command = "git reset --hard \"$BASE\"";
    let fixture = Fixture::new();
    fixture.write("run.log", b"ignored");
    let told = fixture.told(command);
    assert!(told.contains("made no copy"), "{told}");
    assert!(told.contains(IGNORED_IT_MAY_OVERWRITE), "{told}");
    let large = std::fs::File::create(fixture.at("large.bin")).unwrap();
    large.set_len(MOST_UNTRACKED_BYTES + 1).unwrap();
    fixture.write("unstaged", RAW);
    let told = fixture.told(command);
    for named in [IGNORED_IT_MAY_OVERWRITE, UNTRACKED_IT_MAY_OVERWRITE] {
        assert!(told.contains(named), "{told}");
    }
    assert_eq!(fixture.copies("a")[0].files, [Path::new("unstaged")]);
}

#[test]
fn more_untracked_bytes_than_the_limit_are_refused_with_the_largest_named() {
    let fixture = Fixture::with_untracked();
    let large = std::fs::File::create(fixture.at("large.bin")).unwrap();
    large.set_len(MOST_UNTRACKED_BYTES).unwrap();
    let refused = fixture.asks("git clean -fd").unwrap();
    assert_eq!(refused.answer, Answer::Refuse);
    let reason = &refused.advice.reason;
    assert!(
        reason.contains("The largest: large.bin (200 MB)"),
        "{reason}"
    );
    assert_eq!(fixture.copies("a"), []);
    std::fs::write(fixture.at(".git/info/exclude"), "large.bin\n").unwrap();
    fixture.told("git clean -fdx");
}

#[test]
fn a_copy_that_cannot_be_made_is_told_and_does_not_refuse() {
    let fixture = Fixture::dirty();
    std::fs::write(fixture.at(".git/refs/wf"), "in the way of refs/wf/kept/").unwrap();
    let told = fixture.told("git reset --hard");
    assert!(told.contains("made no copy"), "{told}");
}

#[test]
fn a_clean_git_lists_only_in_part_gets_no_copy_that_looks_whole() {
    let fixture = Fixture::with_untracked();
    fixture.write("shut/loose", b"loose");
    fixture.permit("shut", 0o444);
    let answer = fixture.call("git clean -fd").answer();
    fixture.permit("shut", 0o755);
    let Err(error) = answer else {
        panic!("the guard took a part for the whole");
    };
    let error = error.to_string();
    assert!(error.contains("git does not say what a clean"), "{error}");
    assert_eq!(fixture.copies("a"), []);
}

#[test]
fn a_restore_writes_nothing_over_newer_uncommitted_changes() {
    let fixture = Fixture::dirty();
    fixture.told("git reset --hard");
    fixture.git(&["reset", "-q", "--hard"]);
    fixture.write("unstaged", b"newer");
    let refused = fixture.restores(&[]).unwrap_err().to_string();
    assert!(
        refused.contains("nothing was restored: unstaged"),
        "{refused}"
    );
    assert_eq!(fixture.status(), " M unstaged\0");
    assert_eq!(fixture.read("unstaged"), b"newer");

    fixture.git(&["add", "unstaged"]);
    fixture.write("new/staged", b"newer and untracked");
    let refused = fixture.restores(&[]).unwrap_err().to_string();
    assert!(refused.contains("new/staged, unstaged"), "{refused}");

    fixture.restores(&["both", "run.sh"]).unwrap();
    assert_eq!(fixture.read("both"), b"both, unstaged");
    assert_eq!(fixture.read("unstaged"), b"newer");
    assert_eq!(fixture.read("new/staged"), b"newer and untracked");
    assert!(fixture.restores(&["nothing"]).is_err());
}

#[test]
fn a_restore_after_only_the_unstaged_part_went_keeps_what_is_staged() {
    let fixture = Fixture::dirty();
    let before = fixture.status();
    fixture.told("git checkout .");
    fixture.git(&["checkout", "-q", "."]);
    assert_ne!(fixture.status(), before);
    fixture.restores(&[]).unwrap();
    assert_eq!(fixture.status(), before);
    fixture.restores(&[]).unwrap();
    assert_eq!(fixture.status(), before);
}

#[test]
fn a_restore_does_not_write_through_a_link_or_over_a_folder() {
    let fixture = Fixture::with_untracked();
    fixture.told("git clean -fd");
    fixture.git(&["clean", "-q", "-fd"]);
    std::fs::create_dir(fixture.top("b")).unwrap();
    std::os::unix::fs::symlink(fixture.top("b"), fixture.at("deep")).unwrap();
    std::fs::create_dir(fixture.at("loose")).unwrap();
    let refused = fixture.restores(&[]).unwrap_err().to_string();
    assert!(refused.contains("deep/er/tool, loose"), "{refused}");
    assert!(!fixture.top("b").join("er").exists());
}

#[test]
fn a_repository_with_no_commit_yet_gets_its_copy_too() {
    let fixture = Fixture::new();
    fixture.git(&["update-ref", "-d", "HEAD"]);
    fixture.told("git reset --hard");
    fixture.git(&["reset", "-q", "--hard"]);
    fixture.restores(&[]).unwrap();
    assert_eq!(fixture.read("both"), b"committed");
}

#[test]
fn a_copy_goes_after_its_time_or_when_dropped() {
    let fixture = Fixture::dirty();
    let top = fixture.top("a");
    fixture.told("git reset --hard");
    let almost = now() + KEPT_FOR - jiff::SignedDuration::from_secs(1);
    drop_old(&top, almost).unwrap();
    assert_eq!(fixture.copies("a").len(), 1);
    drop_old(&top, now() + KEPT_FOR).unwrap();
    assert_eq!(fixture.copies("a"), []);

    fixture.told("git reset --hard");
    let id = fixture.copies("a")[0].id.clone();
    assert!(drop_one(&top, "nothing").is_err());
    drop_one(&top, &id).unwrap();
    assert_eq!(fixture.copies("a"), []);
}

#[test]
fn a_reset_is_copied_behind_programs_that_run_their_arguments_and_after_scripts_that_move() {
    let fixture = Fixture::dirty();
    for command in [
        "flock build.lock git reset --hard",
        "git ls-files -m | xargs git checkout --",
        "find . -name unstaged -exec git checkout -- {} +",
        "flock build.lock -c 'cd / && ls'; git reset --hard",
    ] {
        let copied = fixture.would_copy(command);
        assert!(
            copied["a"].contains(&PathBuf::from("unstaged")),
            "{command}"
        );
    }
}
