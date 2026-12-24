use std::collections::BTreeMap;
use std::process::{Command, Stdio};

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

    fn with_two_commits() -> Fixture {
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

    fn dirty() -> Fixture {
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

    fn copied(&self) -> Fixture {
        let folder = tempfile::tempdir().unwrap();
        let to = folder.path().to_str().unwrap();
        let copied = run("cp", self.folder.path(), &["-a", "a", to]);
        assert!(copied.status.success(), "{copied:?}");
        Fixture { folder }
    }

    fn with_a_remote() -> Fixture {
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
    ] {
        let fixture = dirty.copied();
        let named: Vec<PathBuf> = fixture
            .acts(command)
            .into_iter()
            .flat_map(|act| match act {
                Act::Discards { files }
                | Act::RemovesUntracked { files }
                | Act::Stashes(Stash::Puts { files }) => files,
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
fn staging_and_committing_name_the_files_they_take() {
    let fixture = Fixture::dirty();
    let loose = ["gone", "heap/deep/loose", "loose", "odd \"name\"\t"];
    let staged = |command: &str| match fixture.acts(command).pop() {
        Some(Act::Stages { mut files } | Act::Commits { mut files }) => {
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
fn a_stash_command_says_which_entry_it_takes() {
    let fixture = Fixture::dirty();
    let entry = || Some(String::from("stash@{1}"));
    for (command, stash) in [
        ("git stash pop", Stash::Pops { entry: None }),
        ("git stash pop stash@{1}", Stash::Pops { entry: entry() }),
        ("git stash apply -q 1", Stash::Applies { entry: entry() }),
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
            files: files(&["one"])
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
