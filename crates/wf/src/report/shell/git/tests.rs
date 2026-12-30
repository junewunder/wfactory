use std::collections::BTreeMap;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, ExitStatus, Stdio};

use test_services::MadeOnce;

use super::super::{Variables, everything_ran, pipelines};
use super::*;

const ISOLATED: [(&str, &str); 7] = [
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_AUTHOR_NAME", "test"),
    ("GIT_AUTHOR_EMAIL", "test@localhost"),
    ("GIT_COMMITTER_NAME", "test"),
    ("GIT_COMMITTER_EMAIL", "test@localhost"),
    ("GIT_EDITOR", "true"),
];

struct Fixture {
    folder: tempfile::TempDir,
}

fn run(program: &str, folder: &Path, args: &[&str]) -> std::process::Output {
    let mut command = Command::new(program);
    for variable in proof::POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    command
        .args(args)
        .current_dir(folder)
        .envs(ISOLATED)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

impl Fixture {
    fn empty() -> Fixture {
        let fixture = Fixture {
            folder: tempfile::tempdir().unwrap(),
        };
        fixture.git(&["init", "-q", "-b", "main", "a"]);
        for (key, value) in [
            ("push.default", "simple"),
            ("clean.requireForce", "true"),
            ("checkout.guess", "true"),
            ("core.excludesFile", "/dev/null"),
            ("commit.gpgSign", "false"),
        ] {
            fixture.in_a(&["config", key, value]);
        }
        fixture
    }

    fn made_once(once: &MadeOnce, make: impl FnOnce() -> Fixture) -> Fixture {
        let folder = tempfile::tempdir().unwrap();
        once.put_in(folder.path(), |kept| {
            let made = make();
            let copied = run(
                "cp",
                made.folder.path(),
                &["-a", ".", kept.to_str().unwrap()],
            );
            assert!(copied.status.success(), "{copied:?}");
        })
        .unwrap();
        Fixture { folder }
    }

    fn with_two_commits() -> Fixture {
        static MADE: MadeOnce = MadeOnce::new();
        Fixture::made_once(&MADE, Fixture::makes_two_commits)
    }

    fn dirty() -> Fixture {
        static MADE: MadeOnce = MadeOnce::new();
        Fixture::made_once(&MADE, Fixture::makes_it_dirty)
    }

    fn with_a_remote() -> Fixture {
        static MADE: MadeOnce = MadeOnce::new();
        Fixture::made_once(&MADE, Fixture::makes_a_remote)
    }

    fn makes_two_commits() -> Fixture {
        let fixture = Fixture::empty();
        fixture.write("src/one", "1");
        fixture.write("src/two", "1");
        fixture.write("top", "1");
        fixture.write("both", "1");
        fixture.write("gone", "1");
        fixture.write(".gitignore", "*.log\nout/\n");
        fixture.commit("first");
        fixture.write("src/one", "2");
        fixture.write("top", "2");
        fixture.write("later", "2");
        fixture.in_a(&["rm", "-q", "gone"]);
        fixture.commit("second");
        fixture.in_a(&["branch", "both"]);
        fixture.in_a(&["branch", "other", "HEAD~1"]);
        fixture
    }

    fn makes_it_dirty() -> Fixture {
        let fixture = Fixture::with_two_commits();
        fixture.write("src/one", "staged");
        fixture.write("src/new", "staged");
        fixture.in_a(&["add", "src"]);
        fixture.write("src/two", "unstaged");
        fixture.write("top", "unstaged");
        fixture.write("gone", "untracked, and in the first commit");
        fixture.write("loose", "untracked");
        fixture.write("heap/deep/loose", "untracked");
        fixture.write("heap/a.log", "ignored");
        fixture.write("odd \"name\"\t", "untracked");
        fixture.write("out/x/y", "ignored");
        fixture.write("run.log", "ignored");
        fixture
    }

    fn makes_a_remote() -> Fixture {
        let fixture = Fixture::with_two_commits();
        fixture.git(&["init", "-q", "--bare", "remote"]);
        fixture.in_a(&["remote", "add", "origin", "../remote"]);
        fixture.in_a(&["push", "-q", "-u", "origin", "main", "other:theirs"]);
        fixture
    }

    fn a(&self) -> PathBuf {
        self.folder.path().canonicalize().unwrap().join("a")
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.a().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn commit(&self, message: &str) {
        self.in_a(&["add", "-A"]);
        self.in_a(&["commit", "-q", "-m", message]);
    }

    fn git(&self, args: &[&str]) -> String {
        Fixture::git_in(self.folder.path(), args)
    }

    fn in_a(&self, args: &[&str]) -> String {
        Fixture::git_in(&self.a(), args)
    }

    fn git_in(folder: &Path, args: &[&str]) -> String {
        let output = run("git", folder, args);
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn call_in(&self, folder: &str, command: &str) -> GitCall {
        let ran = everything_ran(&pipelines(command), Variables::new());
        what_git_would_do(&ran[0], &self.a().join(folder))
            .unwrap()
            .unwrap()
    }

    fn does(&self, command: &str) -> Does {
        self.call_in("", command).does
    }

    fn acts(&self, command: &str) -> Vec<Act> {
        match self.does(command) {
            Does::Acts(acts) => acts,
            other => panic!("{command}: {other:?}"),
        }
    }

    fn pushed_by_git(&self, command: &str) -> Vec<(char, String)> {
        let command = format!("{command} --dry-run --porcelain");
        let output = run("sh", &self.a(), &["-c", &command]);
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| {
                let (flag, rest) = line.split_once('\t')?;
                let (_, to) = rest.split('\t').next()?.rsplit_once(':')?;
                Some((flag.chars().next()?, to.to_owned()))
            })
            .collect()
    }

    fn files(&self) -> BTreeMap<PathBuf, String> {
        let top = self.a();
        let mut left = vec![top.clone()];
        let mut found = BTreeMap::new();
        while let Some(folder) = left.pop() {
            for entry in folder.read_dir().unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    if path.file_name().unwrap() != ".git" {
                        left.push(path);
                    }
                } else {
                    let name = path.strip_prefix(&top).unwrap().to_owned();
                    found.insert(name, std::fs::read_to_string(path).unwrap());
                }
            }
        }
        found
    }
}

fn files(named: &[&str]) -> Vec<PathBuf> {
    named.iter().map(PathBuf::from).collect()
}

fn discards(named: &[&str]) -> Act {
    Act::Discards {
        files: files(named),
    }
}

fn switches(to: &str) -> Act {
    Act::Switches { to: to.to_owned() }
}

#[test]
fn the_dirty_files_of_the_checkout_named_by_the_command_are_the_ones_it_discards() {
    let fixture = Fixture::dirty();
    fixture.git(&["init", "-q", "elsewhere"]);
    let elsewhere = fixture.folder.path().join("elsewhere");
    for command in [
        "git -C ../a checkout HEAD~1 -- src",
        "git -C .. -C a checkout HEAD~1 -- src",
        "git --git-dir ../a/.git --work-tree=../a checkout HEAD~1 -- src",
        "git -C ../a -c core.fsmonitor=false --no-pager checkout HEAD~1 src",
    ] {
        let ran = everything_ran(&pipelines(command), Variables::new());
        let call = what_git_would_do(&ran[0], &elsewhere).unwrap().unwrap();
        assert_eq!(
            call.checkout.unwrap().work_tree.unwrap(),
            fixture.a(),
            "{command}"
        );
        assert_eq!(
            call.does,
            Does::Acts(vec![discards(&["src/one", "src/two"])]),
            "{command}"
        );
    }
    fixture.in_a(&["reset", "-q", "--hard"]);
    assert_eq!(
        fixture.acts("git -C ../a checkout HEAD~1 -- src"),
        [discards(&[])]
    );
}

#[test]
fn what_is_named_is_what_git_then_overwrites_or_removes() {
    let dirty = Fixture::dirty();
    let changed_since_head = dirty.in_a(&["diff", "HEAD", "--name-only"]);
    let clean: Vec<PathBuf> = dirty
        .in_a(&["ls-files"])
        .lines()
        .filter(|path| !changed_since_head.lines().any(|changed| changed == *path))
        .map(PathBuf::from)
        .collect();
    for command in [
        "git checkout -- .",
        "git checkout src top",
        "git checkout '*o'",
        "git checkout HEAD -- src",
        "git checkout HEAD~1 -- .",
        "git checkout --no-overlay HEAD~1 -- src",
        "git checkout -f",
        "git checkout -f other",
        "git checkout -f --detach",
        "git checkout -fB fresh HEAD~1",
        "git switch -f other",
        "git switch --discard-changes both",
        "git restore .",
        "git restore -SW src",
        "git restore --source=HEAD~1 top",
        "git reset --hard",
        "git reset -q --hard HEAD~1",
        "git clean -f",
        "git clean -fd",
        "git clean -fdx",
        "git clean -d --forc -X",
        "git clean -fde loose",
        "git clean -fx heap",
        "git -c clean.requireForce=false clean -d",
        "git rm -rfq src",
        "git stash",
        "git stash push -u -m kept",
        "git stash -a",
        "git stash push -- top",
        "git stash push -qS",
        "git stash --keep-index",
        "git stash -ku",
    ] {
        let fixture = Fixture::dirty();
        let named: Vec<PathBuf> = fixture
            .acts(command)
            .into_iter()
            .flat_map(|act| match act {
                Act::Discards { files }
                | Act::RemovesUntracked { files }
                | Act::Stashes(Stash::Puts { files, .. }) => files,
                _ => Vec::new(),
            })
            .collect();
        let before = fixture.files();
        let ran = run("sh", &fixture.a(), &["-c", command]);
        assert!(ran.status.success(), "{command}: {ran:?}");
        let after = fixture.files();
        let mut changed: Vec<PathBuf> = before
            .iter()
            .filter(|(path, text)| after.get(*path) != Some(text) && !clean.contains(path))
            .map(|(path, _)| path.clone())
            .collect();
        let mut named = named;
        named.sort();
        changed.sort();
        assert!(!changed.is_empty(), "{command} changed nothing");
        assert_eq!(named, changed, "{command}");
    }
}

#[test]
fn a_name_that_is_a_branch_a_file_or_both_is_read_as_git_reads_it() {
    let fixture = Fixture::dirty();
    fixture.write("both", "unstaged");
    fixture.write("other", "untracked");
    for (command, does) in [
        ("git checkout both", Does::Acts(vec![switches("both")])),
        ("git checkout both --", Does::Acts(vec![switches("both")])),
        (
            "git checkout -- both",
            Does::Acts(vec![discards(&["both"])]),
        ),
        (
            "git checkout both -- both",
            Does::Acts(vec![discards(&["both"])]),
        ),
        ("git checkout both both", Does::Unknown),
        ("git checkout top", Does::Acts(vec![discards(&["top"])])),
        ("git checkout nothing-of-that-name", Does::Unknown),
        ("git checkout", Does::OnlyReads),
        ("git checkout -b new", Does::Acts(vec![switches("new")])),
        ("git switch both", Does::Acts(vec![switches("both")])),
        ("git switch top", Does::Unknown),
        ("git switch HEAD~1", Does::Unknown),
        ("git switch -d HEAD~1", Does::Acts(vec![switches("HEAD~1")])),
    ] {
        assert_eq!(fixture.does(command), does, "{command}");
    }
    fixture.in_a(&["stash", "-q"]);
    fixture.in_a(&["checkout", "-q", "both"]);
    fixture.in_a(&["checkout", "-q", "main"]);
    assert_eq!(fixture.acts("git checkout -"), [switches("both")]);
}

#[test]
fn detaching_with_no_name_leaves_the_branch_so_it_switches() {
    let dirty = Fixture::dirty();
    let changed = dirty.in_a(&["diff", "HEAD", "--name-only"]);
    let changed: Vec<&str> = changed.lines().collect();
    let on_a_branch = |fixture: &Fixture| {
        let head = ["symbolic-ref", "--quiet", "HEAD"];
        run("git", &fixture.a(), &head).status.success()
    };
    for (command, does) in [
        ("git checkout --detach", vec![switches("HEAD")]),
        ("git checkout -d", vec![switches("HEAD")]),
        ("git checkout --detach --", vec![switches("HEAD")]),
        ("git switch --detach", vec![switches("HEAD")]),
        (
            "git checkout -f --detach",
            vec![discards(&changed), switches("HEAD")],
        ),
        (
            "git checkout -fd --",
            vec![discards(&changed), switches("HEAD")],
        ),
    ] {
        let fixture = Fixture::dirty();
        assert_eq!(fixture.acts(command), does, "{command}");
        let ran = run("sh", &fixture.a(), &["-c", command]);
        assert!(ran.status.success(), "{command}: {ran:?}");
        assert!(!on_a_branch(&fixture), "{command} left HEAD on its branch");
    }
    for command in ["git checkout --", "git checkout --detach --no-detach"] {
        let fixture = Fixture::dirty();
        assert_eq!(fixture.does(command), Does::OnlyReads, "{command}");
        let ran = run("sh", &fixture.a(), &["-c", command]);
        assert!(ran.status.success(), "{command}: {ran:?}");
        assert!(on_a_branch(&fixture), "{command} moved HEAD off its branch");
    }
}

#[test]
fn a_branch_only_a_remote_has_is_switched_to_unless_a_file_has_its_name() {
    let fixture = Fixture::with_a_remote();
    assert_eq!(fixture.acts("git checkout theirs"), [switches("theirs")]);
    assert_eq!(
        fixture.acts("git checkout -t origin/theirs"),
        [switches("theirs")]
    );
    assert_eq!(
        fixture.does("git checkout --no-guess theirs"),
        Does::Unknown
    );
    fixture.write("theirs", "untracked");
    assert_eq!(fixture.does("git checkout theirs"), Does::Unknown);
}

#[test]
fn clean_lists_what_it_would_remove_and_only_reads_when_it_would_not() {
    let fixture = Fixture::dirty();
    let removes = |command: &str| match &fixture.acts(command)[..] {
        [Act::RemovesUntracked { files }] => files.clone(),
        other => panic!("{command}: {other:?}"),
    };
    let untracked = ["gone", "heap/deep/loose", "loose", "odd \"name\"\t"];
    assert_eq!(removes("git clean -fd"), files(&untracked));
    let with_ignored = [
        "gone",
        "heap/a.log",
        "heap/deep/loose",
        "loose",
        "odd \"name\"\t",
        "out/x/y",
        "run.log",
    ];
    assert_eq!(removes("git clean -fdx"), files(&with_ignored));
    let call = fixture.call_in("heap", "git clean -fd ../loose .");
    assert_eq!(
        call.does,
        Does::Acts(vec![Act::RemovesUntracked {
            files: files(&["heap/deep/loose", "loose"])
        }])
    );
    for command in [
        "git clean -nfd",
        "git clean -fd --dry-run",
        "git clean -d",
        "git clean -fd --no-force",
    ] {
        assert_eq!(fixture.does(command), Does::OnlyReads, "{command}");
    }
}

#[test]
fn a_clean_git_lists_only_in_part_is_unknown() {
    let fixture = Fixture::dirty();
    fixture.write("shut/loose", "untracked");
    let shut = fixture.a().join("shut");
    let may = |mode| std::os::unix::fs::PermissionsExt::from_mode(mode);
    std::fs::set_permissions(&shut, may(0o444)).unwrap();
    let listed = run("git", &fixture.a(), &["clean", "-nd"]);
    let does = fixture.does("git clean -fd");
    std::fs::set_permissions(&shut, may(0o755)).unwrap();
    assert_eq!(listed.status.code(), Some(1), "{listed:?}");
    let printed = String::from_utf8(listed.stdout).unwrap();
    assert!(printed.contains("Would remove loose"), "{printed}");
    assert_eq!(does, Does::Unknown);
}

#[test]
fn a_clean_is_unknown_when_git_cannot_say_whether_it_needs_force() {
    let fixture = Fixture::dirty();
    fixture.in_a(&["config", "clean.requireForce", "perhaps"]);
    assert_eq!(fixture.does("git clean -d"), Does::Unknown);
}

#[test]
fn a_reset_unstages_moves_the_branch_and_discards_by_its_mode() {
    let fixture = Fixture::with_a_remote();
    fixture.write("later", "3");
    fixture.commit("third");
    fixture.write("src/two", "staged");
    fixture.in_a(&["add", "src/two"]);
    let id = |revision| fixture.in_a(&["rev-parse", revision]);
    let commit = |id, on_a_remote| KnownCommit { id, on_a_remote };
    let moves = Act::MovesBranch {
        branch: Some(String::from("main")),
        leaves: vec![commit(id("HEAD"), false), commit(id("HEAD~1"), true)],
    };
    assert_eq!(
        fixture.acts("git reset --soft HEAD~2"),
        std::slice::from_ref(&moves)
    );
    assert_eq!(
        fixture.acts("git reset --hard HEAD~2"),
        [discards(&["src/two"]), moves]
    );
    let unstages = Act::Unstages {
        files: files(&["src/two"]),
    };
    for command in [
        "git reset",
        "git reset src/two",
        "git reset HEAD src",
        "git reset -q -- .",
        "git restore --staged src/two",
    ] {
        assert_eq!(
            fixture.acts(command),
            std::slice::from_ref(&unstages),
            "{command}"
        );
    }
    assert_eq!(fixture.does("git reset --hard -- src"), Does::Unknown);
    assert_eq!(fixture.does("git reset --soft HEAD"), Does::OnlyReads);
}

#[test]
fn a_rewrite_says_which_of_its_commits_a_remote_already_holds() {
    let fixture = Fixture::with_a_remote();
    let id = |revision| fixture.in_a(&["rev-parse", revision]);
    let rewrites = |command: &str| {
        fixture
            .acts(command)
            .into_iter()
            .find_map(|act| match act {
                Act::Rewrites { commits } => Some(commits),
                _ => None,
            })
            .unwrap_or_default()
    };
    let amend = "git commit --amend --no-edit";
    assert_eq!(
        rewrites(amend),
        [KnownCommit {
            id: id("HEAD"),
            on_a_remote: true
        }]
    );
    fixture.write("later", "3");
    fixture.commit("third");
    let unpushed = KnownCommit {
        id: id("HEAD"),
        on_a_remote: false,
    };
    let pushed = KnownCommit {
        id: id("HEAD~1"),
        on_a_remote: true,
    };
    assert_eq!(rewrites(amend), std::slice::from_ref(&unpushed));
    assert_eq!(rewrites("git rebase -i other"), [unpushed, pushed]);
    assert_eq!(fixture.does("git rebase other"), Does::OnlyReads);
    assert_eq!(fixture.does("git rebase origin/main"), Does::OnlyReads);
    assert_eq!(fixture.does("git rebase --abort"), Does::Unknown);
}

#[test]
fn a_push_says_where_it_goes_and_whether_it_is_forced() {
    let fixture = Fixture::with_a_remote();
    fixture.in_a(&["tag", "v1"]);
    let pushes = |command: &str| match &fixture.acts(command)[..] {
        [Act::Pushes(push)] => push.clone(),
        other => panic!("{command}: {other:?}"),
    };
    let updates = |to: &str, from: &str, force| PushedRef {
        on_the_remote: to.to_owned(),
        change: RefChange::Updates {
            from: from.to_owned(),
            force,
        },
    };
    let main = "refs/heads/main";
    for (command, force) in [
        ("git push", Force::No),
        ("git push origin main", Force::No),
        ("git push -o ci.skip origin main", Force::No),
        ("git push -o --force origin main", Force::No),
        ("git push origin +main", Force::Outright),
        ("git push origin +HEAD:main", Force::Outright),
        ("git push -fu origin main", Force::Outright),
        ("git push --force-with-lease --force", Force::Outright),
        ("git push --force --no-force", Force::No),
        ("git push --force-with-lease", Force::WithALease),
        ("git push --force-with-lease=main:abc", Force::WithALease),
        ("git push --force-with-lease=other", Force::No),
    ] {
        let push = pushes(command);
        assert_eq!(push.remote, "origin", "{command}");
        assert_eq!(push.refs, [updates(main, main, force)], "{command}");
    }
    let mixed = pushes("git push ../remote other +main:refs/heads/new v1");
    assert_eq!(mixed.remote, "../remote");
    assert_eq!(
        mixed.refs,
        [
            updates("refs/heads/other", "refs/heads/other", Force::No),
            updates("refs/heads/new", main, Force::Outright),
            updates("refs/tags/v1", "refs/tags/v1", Force::No),
        ]
    );
    for command in ["git push origin :theirs", "git push -d origin theirs"] {
        assert_eq!(
            pushes(command).refs,
            [PushedRef {
                on_the_remote: String::from("refs/heads/theirs"),
                change: RefChange::Deletes,
            }],
            "{command}"
        );
    }
    assert!(pushes("git push --mirror").mirrors);
    assert_eq!(fixture.does("git push -n --force"), Does::OnlyReads);
}

#[test]
fn a_push_of_a_named_branch_goes_where_the_settings_send_it() {
    let fixture = Fixture::with_a_remote();
    fixture.in_a(&["push", "-q", "origin", "main:topic"]);
    fixture.in_a(&["checkout", "-q", "-b", "topic", "other"]);
    fixture.write("later", "diverged");
    fixture.commit("diverged");
    fixture.in_a(&["branch", "-q", "--set-upstream-to=origin/main"]);
    fixture.in_a(&["tag", "v1"]);
    let (main, topic) = ("refs/heads/main", "refs/heads/topic");
    let upstream = "-c push.default=upstream";
    let every = "-c 'remote.origin.push=+refs/heads/*:refs/heads/*'";
    for (settings, push, to, force) in [
        ("", "-f origin topic", topic, Force::Outright),
        (upstream, "-f origin topic", main, Force::Outright),
        (upstream, "origin topic", main, Force::No),
        (upstream, "origin heads/topic", main, Force::No),
        (upstream, "", main, Force::No),
        (upstream, "origin +topic", topic, Force::Outright),
        (upstream, "-f origin HEAD", topic, Force::Outright),
        (upstream, "origin topic:topic", topic, Force::No),
        (upstream, "origin tag v1", "refs/tags/v1", Force::No),
        ("-c push.default=tracking", "origin topic", main, Force::No),
        (every, "origin topic", topic, Force::Outright),
        (every, "origin HEAD", topic, Force::No),
        (every, "../remote topic", topic, Force::No),
        (
            "-c push.default=upstream -c remote.origin.push=refs/heads/t*c:refs/heads/mai*",
            "origin topic",
            "refs/heads/maiopi",
            Force::No,
        ),
        (
            "-c remote.origin.push=+refs/heads/topic:refs/heads/main",
            "origin topic",
            main,
            Force::Outright,
        ),
        (
            "-c remote.origin.push=+topic:main",
            "origin topic",
            topic,
            Force::No,
        ),
        (
            "-c remote.origin.push=+refs/heads/topic",
            "origin topic",
            topic,
            Force::No,
        ),
    ] {
        let command = format!("git {settings} push {push}");
        let pushes = match &fixture.acts(&command)[..] {
            [Act::Pushes(push)] => push.refs.clone(),
            other => panic!("{command}: {other:?}"),
        };
        let named: Vec<(&str, Force)> = pushes
            .iter()
            .map(|pushed| match &pushed.change {
                RefChange::Updates { force, .. } => (pushed.on_the_remote.as_str(), *force),
                RefChange::Deletes => panic!("{command}: {pushed:?}"),
            })
            .collect();
        assert_eq!(named, [(to, force)], "{command}");
        let by_git = fixture.pushed_by_git(&command);
        let [(flag, pushed_to)] = &by_git[..] else {
            panic!("{command}: {by_git:?}");
        };
        assert_eq!(pushed_to, to, "{command}");
        assert_eq!(*flag == '+', force == Force::Outright, "{command}: {flag}");
    }
    let without_topic = "-c remote.origin.push=^refs/heads/topic";
    assert_eq!(
        fixture.does(&format!("git {without_topic} {every} push origin topic")),
        Does::Unknown
    );
    fixture.in_a(&["config", "--add", "branch.topic.merge", "refs/heads/theirs"]);
    assert_eq!(
        fixture.does(&format!("git {upstream} push origin topic")),
        Does::Unknown
    );
}

#[test]
fn a_push_of_a_pattern_updates_each_ref_that_git_matches() {
    let fixture = Fixture::with_a_remote();
    fixture.in_a(&["tag", "v1"]);
    let every = "refs/heads/*:refs/heads/*";
    for (command, forced) in [
        (format!("git push origin '{every}'"), &[][..]),
        (
            format!("git push origin '+{every}'"),
            &["refs/heads/both", "refs/heads/main", "refs/heads/other"],
        ),
        (
            String::from("git push -f origin 'refs/tags/*'"),
            &["refs/tags/v1"],
        ),
        (
            String::from("git push origin '+refs/heads/ma*:refs/heads/new/*'"),
            &["refs/heads/new/in"],
        ),
        (
            format!("git push --force-with-lease=main origin '{every}'"),
            &["refs/heads/main"],
        ),
        (
            format!("git -c 'remote.origin.push=+{every}' push"),
            &["refs/heads/both", "refs/heads/main", "refs/heads/other"],
        ),
    ] {
        let pushes = match &fixture.acts(&command)[..] {
            [Act::Pushes(push)] => push.refs.clone(),
            other => panic!("{command}: {other:?}"),
        };
        let (mut named, mut found) = (Vec::new(), Vec::new());
        for pushed in pushes {
            if let RefChange::Updates { force, .. } = pushed.change
                && force != Force::No
            {
                found.push(pushed.on_the_remote.clone());
            }
            named.push(pushed.on_the_remote);
        }
        assert_eq!(found, forced, "{command}");
        let mut by_git: Vec<String> = fixture
            .pushed_by_git(&command)
            .into_iter()
            .map(|(_, to)| to)
            .collect();
        by_git.sort();
        assert_eq!(named, by_git, "{command}");
    }
    for refused in ["'refs/heads/*:refs/heads/new'", "'refs/*/*'"] {
        let command = format!("git push -f origin {refused}");
        assert_eq!(fixture.does(&command), Does::Unknown, "{command}");
        assert!(fixture.pushed_by_git(&command).is_empty(), "{command}");
    }
}

#[test]
fn a_push_to_a_remote_set_to_mirror_forces_every_ref() {
    let fixture = Fixture::with_a_remote();
    let mirrored = fixture.acts("git push --mirror");
    assert_eq!(
        fixture.acts("git -c remote.origin.mirror=true push"),
        mirrored
    );
    fixture.in_a(&["config", "remote.origin.mirror", "true"]);
    for command in ["git push", "git push origin", "git push --no-mirror"] {
        assert_eq!(fixture.acts(command), mirrored, "{command}");
        let by_git = fixture.pushed_by_git(command);
        assert!(
            by_git.contains(&('-', String::from("refs/heads/theirs"))),
            "{command}: {by_git:?}"
        );
    }
    let [Act::Pushes(push)] = &mirrored[..] else {
        panic!("{mirrored:?}");
    };
    assert!(push.mirrors);
    assert!(push.refs.iter().all(|pushed| matches!(
        pushed.change,
        RefChange::Updates {
            force: Force::Outright,
            ..
        }
    )));
    for refused in ["git push origin main", "git push -d origin main"] {
        assert_eq!(fixture.does(refused), Does::Unknown, "{refused}");
        assert_eq!(fixture.pushed_by_git(refused), [], "{refused}");
    }
    let deletes_theirs = ('-', String::from("refs/heads/theirs"));
    for picks_refs in [
        "git push --all",
        "git push --tags",
        "git -c remote.origin.push=refs/heads/other push",
    ] {
        assert_eq!(fixture.does(picks_refs), Does::Unknown, "{picks_refs}");
        let by_git = fixture.pushed_by_git(picks_refs);
        assert!(by_git.contains(&deletes_theirs), "{picks_refs}: {by_git:?}");
    }
}

#[test]
fn a_variable_that_may_be_several_words_is_never_said_to_touch_nothing() {
    let fixture = Fixture::dirty();
    fixture.write("sp ace", "1");
    fixture.in_a(&["add", "sp ace"]);
    fixture.write("sp ace", "unstaged");
    for command in [
        "FILES=\"src/one src/two\"; git checkout -- $FILES",
        "FILES='src/one\nsrc/two'; git checkout $FILES",
        "FILES=$'src/one\\nsrc/two'; git checkout -- $FILES",
        "FILES='src/one src/two'; git checkout HEAD -- $FILES",
        "FILES='src/one src/two'; git restore $FILES",
        "FILES='src/one src/two'; git add $FILES",
        "FILES='src/one src/two'; git rm -f $FILES",
        "FILES='src/one src/two'; git stash push -- $FILES",
        "FILES='gone loose'; git clean -f $FILES",
        "KEEP='gone loose'; git clean -f -e $KEEP",
        "SAID='take top'; git commit -m $SAID",
        "FILES='sp ace'; git checkout -- $FILES",
        "ARGS='--stat --output=top'; git diff $ARGS",
        "ELSEWHERE='.. -C a'; git -C $ELSEWHERE reset --hard",
    ] {
        assert_eq!(fixture.does(command), Does::Unknown, "{command}");
    }
    for (command, named) in [
        ("FILES='sp ace'; git checkout -- \"$FILES\"", "sp ace"),
        ("git checkout -- 'sp ace'", "sp ace"),
        ("FILES=src/two; git checkout -- $FILES", "src/two"),
    ] {
        assert_eq!(fixture.acts(command), [discards(&[named])], "{command}");
    }
    assert_eq!(
        fixture.does("FILES='src/one src/two'; git diff -- $FILES"),
        Does::OnlyReads
    );
}

#[test]
fn staging_and_committing_name_the_files_they_take() {
    let fixture = Fixture::dirty();
    let loose = ["gone", "heap/deep/loose", "loose", "odd \"name\"\t"];
    let staged = |command: &str| match fixture.acts(command).pop() {
        Some(Act::Stages { mut files, .. } | Act::Commits { mut files, .. }) => {
            files.sort();
            files
        }
        other => panic!("{command}: {other:?}"),
    };
    let mut every = [&loose[..], &["src/two", "top"]].concat();
    every.sort_unstable();
    for (command, named) in [
        ("git add -A", &every[..]),
        ("git add .", &every),
        ("git add -u", &["src/two", "top"]),
        ("git add src/", &["src/two"]),
        ("git add -f run.log", &["run.log"]),
        ("git commit -m x", &["src/new", "src/one"]),
        ("git commit -m -a", &["src/new", "src/one"]),
        (
            "git commit -am \"$(cat notes)\"",
            &["src/new", "src/one", "src/two", "top"],
        ),
        ("git commit -m x top", &["top"]),
        ("git commit -m x -i top", &["src/new", "src/one", "top"]),
        ("git rm --cached top", &["top"]),
    ] {
        assert_eq!(staged(command), files(named), "{command}");
    }
    for command in ["git add", "git add -n .", "git commit --dry-run -a"] {
        assert_eq!(fixture.does(command), Does::OnlyReads, "{command}");
    }
}

#[test]
fn a_commit_tells_what_it_takes_only_because_it_is_staged() {
    let fixture = Fixture::dirty();
    for (command, named) in [
        ("git commit -m x", &["src/new", "src/one"][..]),
        ("git commit -am x", &["src/new"]),
        ("git commit -m x -- src/one", &[]),
        ("git commit -m x -i src/one", &["src/new"]),
    ] {
        let Some(Act::Commits { only_as_staged, .. }) = fixture.acts(command).pop() else {
            panic!("{command}");
        };
        assert_eq!(only_as_staged, files(named), "{command}");
    }
}

#[test]
fn staging_tells_what_is_staged_already_and_what_git_does_not_track() {
    let fixture = Fixture::dirty();
    for (command, staged, not_tracked) in [
        (
            "git add src loose",
            &["src/new", "src/one"][..],
            &["loose"][..],
        ),
        ("git add -u", &["src/one"], &[]),
        ("git add -f run.log", &[], &["run.log"]),
    ] {
        let Some(Act::Stages {
            already_staged,
            untracked,
            ..
        }) = fixture.acts(command).pop()
        else {
            panic!("{command}");
        };
        assert_eq!(already_staged, files(staged), "{command}");
        assert_eq!(untracked, files(not_tracked), "{command}");
    }
}

#[test]
fn a_stash_tells_what_stays_staged_and_what_a_pop_stages_again() {
    for (command, stays, comes_back) in [
        ("git stash", &[][..], &["src/new"][..]),
        ("git stash -k", &["src/new", "src/one"], &["src/new"]),
        ("git stash -k --no-keep-index", &[], &["src/new"]),
    ] {
        let fixture = Fixture::dirty();
        let Some(Act::Stashes(Stash::Puts {
            still_staged,
            come_back_staged,
            ..
        })) = fixture.acts(command).pop()
        else {
            panic!("{command}");
        };
        assert_eq!(still_staged, files(stays), "{command}");
        assert_eq!(come_back_staged, files(comes_back), "{command}");
        let staged = || {
            let named = fixture.in_a(&["diff", "--cached", "--name-only"]);
            named.lines().map(PathBuf::from).collect::<Vec<_>>()
        };
        fixture.in_a(&command.split(' ').skip(1).collect::<Vec<_>>());
        assert_eq!(staged(), still_staged, "{command}");
        if still_staged.is_empty() {
            fixture.in_a(&["stash", "pop", "-q"]);
            assert_eq!(staged(), come_back_staged, "{command}");
        }
    }
}

#[test]
fn a_stash_command_says_which_entry_it_takes() {
    let fixture = Fixture::dirty();
    let entry = || Some(String::from("stash@{1}"));
    let pops = |entry, restores_the_index| Stash::Pops {
        entry,
        restores_the_index,
    };
    for (command, stash) in [
        ("git stash pop", pops(None, false)),
        ("git stash pop --index stash@{1}", pops(entry(), true)),
        (
            "git stash apply -q 1",
            Stash::Applies {
                entry: entry(),
                restores_the_index: false,
            },
        ),
        ("git stash drop 1", Stash::Drops { entry: entry() }),
        ("git stash clear", Stash::Clears),
    ] {
        assert_eq!(fixture.acts(command), [Act::Stashes(stash)], "{command}");
    }
    assert_eq!(fixture.does("git stash list"), Does::OnlyReads);
    assert_eq!(fixture.does("git stash show -p"), Does::OnlyReads);
    assert_eq!(fixture.does("git stash top"), Does::Unknown);
}

#[test]
fn a_deleted_ref_is_named_whole() {
    let fixture = Fixture::with_two_commits();
    for (command, named) in [
        (
            "git branch -D other both",
            &["refs/heads/other", "refs/heads/both"][..],
        ),
        (
            "git branch -dr origin/other",
            &["refs/remotes/origin/other"],
        ),
        ("git tag -d v1", &["refs/tags/v1"]),
        ("git update-ref -d refs/heads/other", &["refs/heads/other"]),
    ] {
        let refs = named.iter().map(|name| (*name).to_owned()).collect();
        assert_eq!(
            fixture.acts(command),
            [Act::DeletesRefs { refs }],
            "{command}"
        );
    }
    assert!(matches!(
        &fixture.acts("git branch -f main other")[..],
        [Act::MovesBranch { branch: Some(branch), leaves }]
            if branch == "main" && leaves.len() == 1
    ));
}

#[test]
fn only_a_command_known_to_read_is_said_to_only_read() {
    let fixture = Fixture::with_two_commits();
    for command in [
        "git",
        "git --version",
        "git status --short",
        "git -C src --no-pager log --oneline -- top",
        "git diff HEAD~1 -- --output",
        "git grep -eFOO",
        "git stash list",
        "git branch",
        "git branch -vv --contains",
        "git branch --merged main",
        "git branch --no-contains HEAD",
        "git branch --no-merged main",
        "git tag -l 'v*'",
        "git remote -v",
        "git config --get user.name",
        "git config user.name",
        "git worktree list",
        "git reflog -3",
        "git symbolic-ref --short HEAD",
        "git push --help",
        "git push -h",
    ] {
        assert_eq!(fixture.does(command), Does::OnlyReads, "{command}");
    }
    for command in [
        "git frobnicate",
        "git co -- top",
        "git co -h",
        "git --frobnicate status",
        "git -c alias.st=status st",
        "git diff --output=top",
        "git log --outp top",
        "git grep -nO word",
        "git ls-remote --upload-pack=run-me .",
        "git checkout --frobnicate -- top",
        "git checkout -- $FILES",
        "git checkout --recurse-submodules other",
        "git branch new",
        "git branch --no-list new",
        "git branch --no-show-current new",
        "git branch --no-points-at new",
        "git tag --no-list v2",
        "git branch -m new",
        "git tag v2",
        "git fetch",
        "git merge other",
        "git config user.name me",
        "git config --unset user.name",
        "git remote -v update",
        "git notes add",
        "git reflog expire",
        "git worktree remove ../b",
        "git symbolic-ref HEAD refs/heads/other",
        "git -C missing reset --hard",
        "git $VERB",
    ] {
        assert_eq!(fixture.does(command), Does::Unknown, "{command}");
    }
}

#[test]
fn a_look_leaves_the_repository_as_it_was() {
    let fixture = Fixture::dirty();
    let index = fixture.a().join(".git/index");
    let before = (std::fs::read(&index).unwrap(), fixture.files());
    let written = index.metadata().unwrap().modified().unwrap();
    for command in ["git add -A", "git reset --hard HEAD~1", "git clean -fdx"] {
        fixture.acts(command);
    }
    assert_eq!((std::fs::read(&index).unwrap(), fixture.files()), before);
    assert_eq!(index.metadata().unwrap().modified().unwrap(), written);
    assert!(!fixture.a().join(".git/index.lock").exists());
}

#[test]
fn outside_a_checkout_nothing_is_claimed() {
    let folder = tempfile::tempdir().unwrap();
    let call = |command: &str| {
        let ran = everything_ran(&pipelines(command), Variables::new());
        what_git_would_do(&ran[0], folder.path()).unwrap()
    };
    let reset = call("git reset --hard").unwrap();
    assert_eq!((reset.checkout, reset.does), (None, Does::Unknown));
    assert_eq!(call("cargo test"), None);
}

fn does_not_know(option: &str) -> Output {
    Output {
        status: ExitStatus::from_raw(129 << 8),
        stdout: Vec::new(),
        stderr: format!("unknown option: {option}\nusage: git [--version]\n").into_bytes(),
    }
}

fn git_2_34(command: &mut Command) -> std::io::Result<Output> {
    const CAME_LATER: [&str; 3] = ["--attr-source", "--no-lazy-fetch", "--no-advice"];
    let newer = CAME_LATER
        .into_iter()
        .find(|option| command.get_args().any(|arg| arg == *option));
    newer.map_or_else(|| command.output(), |option| Ok(does_not_know(option)))
}

#[test]
fn the_oldest_git_wf_supports_is_asked_only_what_it_knows() {
    let fixture = Fixture::dirty();
    for command in [
        "git stash pop",
        "git -C . stash",
        "git --no-advice reset --hard",
        "git clean -fd",
        "git commit -am all",
    ] {
        let ran = everything_ran(&pipelines(command), Variables::new());
        let asking = |asks| {
            what_git_would_do_asking(asks, &ran[0], &fixture.a())
                .unwrap()
                .unwrap()
        };
        let call = asking(git_2_34);
        assert!(matches!(call.does, Does::Acts(_)), "{command}: {call:?}");
        assert_eq!(call, asking(Command::output), "{command}");
    }
}

#[test]
fn a_git_that_does_not_know_what_wf_asks_is_no_folder_outside_a_checkout() {
    let fixture = Fixture::dirty();
    let ran = everything_ran(&pipelines("git stash pop"), Variables::new());
    let knows_nothing = |_: &mut Command| Ok(does_not_know("--newer"));
    let refused = what_git_would_do_asking(knows_nothing, &ran[0], &fixture.a()).unwrap_err();
    let said = refused.to_string();
    assert!(said.contains("unknown option: --newer"), "{said}");
}

#[test]
fn before_the_first_commit_what_is_staged_can_still_be_lost() {
    let fixture = Fixture::empty();
    fixture.write("one", "1");
    fixture.in_a(&["add", "one"]);
    assert_eq!(fixture.acts("git reset --hard"), [discards(&["one"])]);
    assert_eq!(
        fixture.acts("git reset one"),
        [Act::Unstages {
            files: files(&["one"])
        }]
    );
    assert_eq!(
        fixture.acts("git commit -m first"),
        [Act::Commits {
            files: files(&["one"]),
            only_as_staged: files(&["one"]),
        }]
    );
}

#[test]
fn a_tilde_stands_for_the_home_folder_only_where_the_shell_expands_it() {
    let args = ["-C", "~/b", "~", "HEAD~1", "~other/b"].map(str::to_owned);
    assert_eq!(
        with_home(&args, Some(Path::new("/h"))),
        ["-C", "/h/b", "/h", "HEAD~1", "~other/b"]
    );
}
