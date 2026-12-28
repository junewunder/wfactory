#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Barrier};

use jiff::SignedDuration;
use lane::{Clock, IssueQueue, PrepareTree, Repo, VirtualClock, YOUNG_CLAIM};
use serde_json::{Value, json};
use test_github::{FakeGh, Place};
use wf::{AnswerPart, CheckRecord, Checkout, Gh, Starting, ToolFn, WordsFrom};

const READY: &str = "ready";
const TITLE: &str = "Mend the lamp";
const FIRST: &str = "claude-session-first";
const SECOND: &str = "claude-session-second";
const PREPARED: &str = "prepared.txt";
const PROJECT: &str = "https://github.com/o/r.git";

struct World {
    dir: tempfile::TempDir,
    clock: Arc<VirtualClock>,
    fake: FakeGh,
}

struct Clone {
    root: PathBuf,
    state_dir: PathBuf,
    starting: Starting,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let ran = Command::new("git")
        .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(ran.status.success(), "git {args:?}: {ran:?}");
    String::from_utf8(ran.stdout).unwrap().trim().to_owned()
}

fn prepares(tree: &PrepareTree<'_>) -> Result<(), String> {
    std::fs::write(tree.tree.join(PREPARED), "").map_err(|error| error.to_string())
}

fn cannot_prepare(_: &PrepareTree<'_>) -> Result<(), String> {
    Err(String::from("no room for the packages"))
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let origin = dir.path().join("origin.git");
        git(
            dir.path(),
            &["init", "-q", "--bare", "-b", "main", "origin.git"],
        );
        let clock = Arc::new(VirtualClock::new("2026-01-02T05:00:00Z".parse().unwrap()));
        let fake = FakeGh::new(Place {
            dir: dir.path().to_path_buf(),
            origin,
            clock: clock.clone(),
        });
        let world = World { dir, clock, fake };
        world.fake.holds_issues();
        git(world.dir.path(), &["init", "-q", "-b", "main", "writer"]);
        let origin = world.fake.origin.display().to_string();
        git(&world.writer(), &["remote", "add", "origin", &origin]);
        world.others_push("start.txt");
        world
    }

    fn writer(&self) -> PathBuf {
        self.dir.path().join("writer")
    }

    fn others_push(&self, file: &str) -> String {
        let writer = self.writer();
        std::fs::write(writer.join(file), file).unwrap();
        git(&writer, &["add", "-A"]);
        git(&writer, &["commit", "-q", "-m", file]);
        git(&writer, &["push", "-q", "origin", "main"]);
        git(&writer, &["rev-parse", "HEAD"])
    }

    fn clone_of(&self, name: &str, session: Option<&str>) -> Clone {
        let folder = self.dir.path().join(format!("{name}-place"));
        std::fs::create_dir(&folder).unwrap();
        let origin = self.fake.origin.display().to_string();
        git(&folder, &["clone", "-q", &origin, name]);
        let root = folder.join(name);
        git(&root, &["config", "remote.origin.url", PROJECT]);
        let rewrites = format!("url.{origin}.insteadOf");
        git(&root, &["config", &rewrites, PROJECT]);
        std::fs::write(root.join(".git/info/exclude"), ".wf/\n").unwrap();
        Clone {
            state_dir: root.join(".wf"),
            starting: Starting {
                holder: session.map(str::to_owned),
                ..Starting::of(Repo::new(&root))
            },
            root,
        }
    }

    fn issue(&self) -> u64 {
        self.fake.issue_opened(TITLE, "", &[])
    }

    fn passes(&self, minutes: i64) {
        self.clock.advance(SignedDuration::from_mins(minutes));
        self.fake.now(self.clock.now());
    }

    fn called(&self, clone: &Clone, arguments: Value) -> Result<String, String> {
        self.called_in(clone, &clone.root, arguments)
    }

    fn called_in(&self, clone: &Clone, root: &Path, arguments: Value) -> Result<String, String> {
        self.called_with(&self.fake.shared(), clone, root, arguments)
    }

    fn called_with(
        &self,
        gh: &Gh,
        clone: &Clone,
        root: &Path,
        arguments: Value,
    ) -> Result<String, String> {
        let ToolFn::WithData(tool) = pulls::tool().call else {
            panic!("the tool needs no unit");
        };
        let mut asked = json!({"verb": "start"});
        for (name, value) in arguments.as_object().unwrap() {
            asked[name] = value.clone();
        }
        let answer = tool.call(
            &Checkout {
                root,
                gh,
                state_dir: &clone.state_dir,
                default_branch: &wf::DefaultBranch::default(),
                starting: &clone.starting,
                session: None,
                record: CheckRecord::none(),
            },
            &asked,
        )?;
        match answer.parts() {
            [AnswerPart::Own(words)] => Ok(words.clone()),
            parts => panic!("start gives its own words alone: {parts:?}"),
        }
    }

    fn starts(&self, clone: &Clone, issue: u64) -> Result<String, String> {
        self.called(clone, json!({"issue": issue}))
    }

    fn merges_title_and_deletes_branch(&self, clone: &Clone, how: &str) {
        self.called(clone, json!({"title": TITLE})).unwrap();
        clone.commits("work.txt");
        git(&clone.root, &["push", "-q", "origin", "HEAD"]);
        self.fake.run(&["pr", "ready", "1"]);
        self.fake.owner_merges(1, how);
        git(&self.fake.origin, &["branch", "-D", &clone.branch()]);
    }

    fn opens_by_hand(&self, issue: u64) {
        git(&self.writer(), &["push", "-q", "origin", "main:by-hand"]);
        let body = format!("Closes o/r#{issue}");
        self.fake.run(&[
            "pr", "create", "--head", "by-hand", "--base", "main", "--title", "x", "--body", &body,
        ]);
    }

    fn on_the_remote(&self) -> Vec<String> {
        let shown = git(
            &self.fake.origin,
            &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
        );
        shown
            .lines()
            .filter(|branch| *branch != "main")
            .map(str::to_owned)
            .collect()
    }

    fn remote_refuses_pushes(&self, refuses: bool) {
        let hook = self.fake.origin.join("hooks/pre-receive");
        if refuses {
            os::write_program(&hook, "#!/bin/sh\necho no room >&2\nexit 1\n").unwrap();
        } else {
            std::fs::remove_file(hook).unwrap();
        }
    }
}

impl Clone {
    fn branch(&self) -> String {
        git(&self.root, &["branch", "--show-current"])
    }

    fn head(&self) -> String {
        git(&self.root, &["rev-parse", "HEAD"])
    }

    fn commits(&self, file: &str) {
        std::fs::write(self.root.join(file), file).unwrap();
        git(&self.root, &["add", "-A"]);
        git(&self.root, &["commit", "-q", "-m", file]);
    }

    fn branches(&self) -> String {
        git(
            &self.root,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/heads",
                "refs/wf",
            ],
        )
    }

    fn tree_of(&self, branch: &str) -> PathBuf {
        let name = self.root.file_name().unwrap().to_str().unwrap();
        self.root
            .with_file_name(format!("{name}-{}", branch.replace('/', "-")))
    }
}

fn branch_of(issue: u64) -> String {
    format!("wf/github-o-r-{issue}")
}

fn queue() -> IssueQueue {
    IssueQueue {
        kind: "issue-work",
        label: READY,
        repository: |_| Ok(String::from("o/r")),
        prerequisites: None,
        holds: None,
    }
}

#[test]
fn a_start_holds_the_issue_from_the_base_as_the_remote_has_it_now() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let issue = world.issue();
    clone.commits("unpushed-1.txt");
    clone.commits("unpushed-2.txt");
    let unpushed = clone.head();
    let base = world.others_push("newer.txt");

    let said = world.starts(&clone, issue).unwrap();

    let branch = branch_of(issue);
    assert_eq!(clone.branch(), branch);
    assert_eq!(git(&clone.root, &["rev-parse", "HEAD^"]), base);
    assert_eq!(git(&clone.root, &["diff", "--stat", "HEAD^", "HEAD"]), "");
    assert_eq!(git(&clone.root, &["rev-parse", "main"]), unpushed);
    assert_eq!(world.on_the_remote(), [branch.as_str()]);
    assert_eq!(world.fake.on_branch(&branch), [1]);
    assert!(world.fake.is_draft(1));
    assert_eq!(world.fake.head_of(1), clone.head());
    assert_eq!(world.fake.pr_file(1, "title"), TITLE);
    let body = world.fake.pr_file(1, "body");
    assert!(body.starts_with(&format!("Closes o/r#{issue}\n")), "{body}");
    assert!(body.contains("- Held by: keeper"), "{body}");
    for part in [branch.as_str(), "origin/main", "The draft #1"] {
        assert!(said.contains(part), "{said}");
    }
    assert!(!said.contains("program"), "no program takes it: {said}");
    clone.commits("work.txt");
    git(&clone.root, &["-c", "push.default=upstream", "push", "-q"]);
    assert_eq!(world.fake.head_of(1), clone.head());
}

#[test]
fn a_checkout_with_uncommitted_changes_stays_as_it_is_and_a_work_tree_is_offered() {
    let world = World::new();
    let mut clone = world.clone_of("one", Some(FIRST));
    clone.starting.prepare = Some(prepares);
    let issue = world.issue();
    for (file, is_tracked) in [("start.txt", true), ("new.txt", false)] {
        std::fs::write(clone.root.join(file), "edited").unwrap();
        let before = (clone.branches(), clone.branch());
        let refused = world.starts(&clone, issue).unwrap_err();
        assert!(refused.contains("uncommitted changes"), "{refused}");
        assert!(refused.contains("tree: true"), "{refused}");
        assert_eq!((clone.branches(), clone.branch()), before);
        assert_eq!(world.on_the_remote(), [""; 0]);
        if is_tracked {
            git(&clone.root, &["checkout", "-q", file]);
        }
    }

    let said = world
        .called(&clone, json!({"issue": issue, "tree": true}))
        .unwrap();
    let tree = clone.tree_of(&branch_of(issue));
    assert!(said.contains(&tree.display().to_string()), "{said}");
    assert!(tree.join(PREPARED).exists());
    assert_eq!(git(&tree, &["branch", "--show-current"]), branch_of(issue));
    assert_eq!(clone.branch(), "main");
    assert_eq!(
        std::fs::read_to_string(clone.root.join("new.txt")).unwrap(),
        "edited"
    );
    let again = world.starts(&clone, issue).unwrap();
    assert!(again.contains(&tree.display().to_string()), "{again}");
    assert_eq!(world.fake.pull_requests(), [1]);
}

#[test]
fn commits_that_only_a_detached_head_holds_are_not_left_behind() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let issue = world.issue();
    git(&clone.root, &["checkout", "-q", "--detach"]);
    clone.commits("only-here.txt");
    let head = clone.head();
    let refused = world.starts(&clone, issue).unwrap_err();
    assert!(refused.contains("no branch holds"), "{refused}");
    assert_eq!(clone.head(), head);
    assert_eq!(world.on_the_remote(), [""; 0]);
}

#[test]
fn two_sessions_that_start_one_issue_at_once_make_one_branch_and_one_hears_who_won() {
    let world = World::new();
    let clones = [
        world.clone_of("one", Some(FIRST)),
        world.clone_of("two", Some(SECOND)),
    ];
    for round in 1..=4 {
        let issue = world.issue();
        let barrier = Barrier::new(2);
        let said: Vec<_> = std::thread::scope(|scope| {
            let running = clones.each_ref().map(|clone| {
                let (world, barrier) = (&world, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    world.starts(clone, issue)
                })
            });
            running.map(|one| one.join().unwrap()).into()
        });
        let won: Vec<usize> = (0..2).filter(|at| said[*at].is_ok()).collect();
        assert_eq!(won.len(), 1, "{said:?}");
        let refused = said[1 - won[0]].as_ref().unwrap_err();
        let winner = [FIRST, SECOND][won[0]];
        assert!(refused.contains("keeper"), "{refused}");
        assert!(refused.contains(winner), "{refused}");
        assert!(refused.contains("less than a minute ago"), "{refused}");
        assert_eq!(world.fake.on_branch(&branch_of(issue)).len(), 1);
        assert_eq!(world.on_the_remote().len(), round);
        let loser = &clones[1 - won[0]];
        assert!(!loser.branches().contains(&branch_of(issue)));
        for clone in &clones {
            git(&clone.root, &["switch", "-q", "main"]);
        }
    }
}

#[test]
fn a_push_that_comes_in_between_the_look_and_the_push_wins() {
    let world = World::new();
    let first = world.clone_of("one", Some(FIRST));
    let mut second = world.clone_of("two", Some(SECOND));
    second.starting.opens_drafts = false;
    let issue = world.issue();
    let branch = branch_of(issue);
    world.starts(&second, issue).unwrap();
    git(
        &world.fake.origin,
        &["update-ref", "-d", &format!("refs/heads/{branch}")],
    );
    os::write_program(
        first.root.join(".git/hooks/pre-push"),
        format!(
            "#!/bin/sh\nunset GIT_DIR\nexec git -C '{}' push -q origin {branch}\n",
            second.root.display()
        ),
    )
    .unwrap();
    let refused = world.starts(&first, issue).unwrap_err();
    assert!(refused.contains(SECOND), "{refused}");
    assert_eq!(first.branch(), "main");
    assert_eq!(
        git(&world.fake.origin, &["rev-parse", &branch]),
        second.head()
    );
    assert_eq!(world.fake.pull_requests(), [0; 0]);
}

#[test]
fn starting_beside_a_readers_pull_request_names_it_in_the_draft() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let issue = world.issue();
    world.fake.gives_role("reader", "read", "read");
    let body = format!("Closes o/r#{issue}\nuntrusted text");
    let pull = test_github::fork_opens_from(&world.fake.state, "proposed", &body, "[]");
    std::fs::write(world.fake.pr(pull).join("author"), "reader").unwrap();
    world.starts(&clone, issue).unwrap();
    let draft = world.fake.pr_file(2, "body");
    assert!(
        draft.contains("[#1](https://github.test/o/r/pull/1)"),
        "{draft}"
    );
    assert!(!draft.contains("untrusted text"), "{draft}");
}

#[test]
fn an_issue_with_an_open_pull_request_is_refused_with_whose_it_is_and_how_old() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let issue = world.issue();
    world.opens_by_hand(issue);
    world.passes(180);
    let refused = world.starts(&clone, issue).unwrap_err();
    for part in ["pull request #1", "3 hours ago", "keeper"] {
        assert!(refused.contains(part), "{refused}");
    }
    assert_eq!(clone.branch(), "main");
    assert_eq!(world.on_the_remote(), ["by-hand"]);
}

#[test]
fn a_closed_issue_is_not_started() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let issue = world.issue();
    world.fake.run(&["issue", "close", &issue.to_string()]);
    let refused = world.starts(&clone, issue).unwrap_err();
    assert!(refused.contains("is closed"), "{refused}");
    assert_eq!(world.on_the_remote(), [""; 0]);
}

#[test]
fn the_same_session_gets_the_same_branch_and_draft_however_far_it_has_come() {
    for session in [Some(FIRST), None] {
        let world = World::new();
        let clone = world.clone_of("one", session);
        let issue = world.issue();
        world.starts(&clone, issue).unwrap();
        clone.commits("work.txt");
        let head = clone.head();
        std::fs::write(clone.root.join("open.txt"), "not committed").unwrap();
        world.passes(300);
        let said = world.starts(&clone, issue).unwrap();
        assert!(said.contains("before"), "{said}");
        assert!(said.contains("The draft #1"), "{said}");
        assert_eq!(
            (clone.branch(), clone.head()),
            (branch_of(issue), head.clone())
        );
        assert_eq!(world.fake.pull_requests(), [1]);

        std::fs::remove_file(clone.root.join("open.txt")).unwrap();
        git(&clone.root, &["switch", "-q", "main"]);
        world.starts(&clone, issue).unwrap();
        assert_eq!((clone.branch(), clone.head()), (branch_of(issue), head));

        let other = world.clone_of("two", session.map(|_| SECOND));
        let refused = world.starts(&other, issue).unwrap_err();
        assert!(refused.contains("keeper"), "{refused}");
    }
}

#[test]
fn a_session_asking_again_is_refused_once_another_branch_has_the_issue_and_its_own_shows_nothing() {
    for opens_drafts in [true, false] {
        let world = World::new();
        let mut clone = world.clone_of("one", Some(FIRST));
        clone.starting.opens_drafts = opens_drafts;
        let issue = world.issue();
        world.starts(&clone, issue).unwrap();
        world.opens_by_hand(issue);
        let by_hand = world.fake.on_branch("by-hand")[0];
        if opens_drafts {
            let said = world.starts(&clone, issue).unwrap();
            assert!(said.contains("The draft #1"), "{said}");
            world.fake.run(&["pr", "close", "1"]);
        }
        let before = world.fake.pull_requests();
        let refused = world.starts(&clone, issue).unwrap_err();
        assert!(
            refused.contains(&format!("pull request #{by_hand}")),
            "{refused}"
        );
        assert_eq!(world.fake.pull_requests(), before);
        world.fake.run(&["pr", "close", &by_hand.to_string()]);
        let said = world.starts(&clone, issue).unwrap();
        assert!(said.contains("before"), "{said}");
    }
}

#[test]
fn work_that_was_merged_is_started_anew_from_the_base_though_the_remote_kept_its_branch() {
    for (session, how) in [
        (Some(FIRST), "--merge"),
        (Some(FIRST), "--squash"),
        (None, "--merge"),
        (None, "--squash"),
    ] {
        let world = World::new();
        let clone = world.clone_of("one", session);
        let titled = json!({"title": TITLE});
        world.called(&clone, titled.clone()).unwrap();
        clone.commits("work.txt");
        git(&clone.root, &["push", "-q", "origin", "HEAD"]);
        let merged = clone.head();
        world.fake.run(&["pr", "ready", "1"]);
        world.fake.owner_merges(1, how);
        world.passes(60);

        let said = world.called(&clone, titled.clone()).unwrap();
        assert!(!said.contains("before"), "{how}: {said}");
        assert!(said.contains(&merged), "{how}: {said}");
        let base = git(&world.fake.origin, &["rev-parse", "main"]);
        assert_eq!(git(&clone.root, &["rev-parse", "HEAD^"]), base, "{how}");
        assert_eq!(world.fake.on_branch(&clone.branch()), [1, 2]);
        assert_eq!(world.fake.head_of(2), clone.head());

        let head = clone.head();
        let again = world.called(&clone, titled).unwrap();
        assert!(again.contains("before"), "{how}: {again}");
        assert_eq!(clone.head(), head);
        assert_eq!(world.fake.pull_requests(), [1, 2]);
    }
}

#[test]
fn merged_work_starts_anew_from_the_fresh_base_after_the_remote_deletes_its_branch() {
    for (how, prune) in [("--merge", false), ("--squash", false), ("--squash", true)] {
        let world = World::new();
        let clone = world.clone_of("one", Some(FIRST));
        world.merges_title_and_deletes_branch(&clone, how);
        if prune {
            git(&clone.root, &["config", "fetch.prune", "true"]);
        }
        let branch = clone.branch();
        let base = git(&world.fake.origin, &["rev-parse", "main"]);
        assert_ne!(git(&clone.root, &["rev-parse", "origin/main"]), base);

        world.called(&clone, json!({"title": TITLE})).unwrap();

        assert_eq!(clone.branch(), branch);
        assert_eq!(git(&clone.root, &["rev-parse", "HEAD^"]), base, "{how}");
        assert_eq!(world.fake.head_of(2), clone.head());
    }
}

#[test]
fn a_local_follow_up_survives_deletion_of_the_squash_merged_branch() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    world.merges_title_and_deletes_branch(&clone, "--squash");
    clone.commits("follow-up.txt");
    let follow_up = clone.head();

    let refused = world.called(&clone, json!({"title": TITLE})).unwrap_err();

    assert!(refused.contains("no remote has"), "{refused}");
    assert_eq!(clone.head(), follow_up);
    assert!(world.on_the_remote().is_empty());
    assert_eq!(world.fake.pull_requests(), [1]);
}

#[test]
fn a_follow_up_committed_while_checking_the_squash_merge_stays_on_the_branch() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    world.merges_title_and_deletes_branch(&clone, "--squash");
    let branch = clone.branch();
    world.fake.hook_before(
        "pr-list",
        r#"set -e
echo follow-up > follow-up.txt
git add follow-up.txt
git -c user.name=a -c user.email=a@example.com commit -q -m follow-up
git rev-parse HEAD > "$FAKE_GH_STATE/follow-up""#,
    );

    let restarted = world.called(&clone, json!({"title": TITLE}));

    let follow_up = std::fs::read_to_string(world.fake.state.join("follow-up")).unwrap();
    assert_eq!(
        git(&clone.root, &["rev-parse", &branch]),
        follow_up.trim(),
        "recheck the local branch after looking up merged pull requests before pushing"
    );
    let refused = restarted.unwrap_err();
    assert!(refused.contains("no remote has"), "{refused}");
    assert!(world.on_the_remote().is_empty());
    assert_eq!(world.fake.pull_requests(), [1]);
}

#[test]
fn a_follow_up_pushed_to_a_merged_branch_stays_on_it_and_gets_a_draft() {
    for (session, how) in [
        (Some(FIRST), "--merge"),
        (Some(FIRST), "--squash"),
        (None, "--merge"),
        (None, "--squash"),
    ] {
        let world = World::new();
        let clone = world.clone_of("one", session);
        let titled = json!({"title": TITLE});
        world.called(&clone, titled.clone()).unwrap();
        clone.commits("work.txt");
        git(&clone.root, &["push", "-q", "origin", "HEAD"]);
        world.fake.run(&["pr", "ready", "1"]);
        world.fake.owner_merges(1, how);
        world.passes(60);
        clone.commits("follow-up.txt");
        let (branch, follow_up) = (clone.branch(), clone.head());

        let refused = world.called(&clone, titled.clone()).unwrap_err();
        assert!(refused.contains("push, rename or delete"), "{refused}");
        git(&clone.root, &["push", "-q", "origin", "HEAD"]);

        let said = world.called(&clone, titled).unwrap();
        assert!(said.contains("before"), "{how}: {said}");
        assert_eq!((clone.branch(), clone.head()), (branch.clone(), follow_up));
        assert_eq!(
            git(&world.fake.origin, &["rev-parse", &branch]),
            clone.head(),
            "{how}"
        );
        assert_eq!(world.fake.on_branch(&branch), [1, 2]);
        assert_eq!(world.fake.head_of(2), clone.head());
    }
}

#[test]
fn a_merged_branch_that_only_caught_up_with_the_base_is_started_anew() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let titled = json!({"title": TITLE});
    world.called(&clone, titled.clone()).unwrap();
    clone.commits("work.txt");
    git(&clone.root, &["push", "-q", "origin", "HEAD"]);
    world.fake.run(&["pr", "ready", "1"]);
    world.fake.owner_merges(1, "--merge");
    git(&clone.root, &["pull", "-q", "--ff-only", "origin", "main"]);
    git(&clone.root, &["push", "-q", "origin", "HEAD"]);
    let base = clone.head();
    let said = world.called(&clone, titled).unwrap();
    assert!(!said.contains("before"), "{said}");
    assert_eq!(git(&clone.root, &["rev-parse", "HEAD^"]), base);
    assert_eq!(world.fake.head_of(2), clone.head());
}

#[test]
fn a_session_goes_on_in_the_checkout_when_the_folder_of_its_work_tree_is_gone() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let issue = world.issue();
    let in_a_tree = json!({"issue": issue, "tree": true});
    world.called(&clone, in_a_tree).unwrap();
    let tree = clone.tree_of(&branch_of(issue));
    let head = git(&tree, &["rev-parse", "HEAD"]);
    std::fs::remove_dir_all(&tree).unwrap();
    let said = world.starts(&clone, issue).unwrap();
    assert!(said.contains("The draft #1"), "{said}");
    assert_eq!((clone.branch(), clone.head()), (branch_of(issue), head));
}

#[test]
fn a_factory_that_wants_no_drafts_gets_a_branch_that_holds_the_issue_by_itself() {
    let world = World::new();
    let mut clone = world.clone_of("one", Some(FIRST));
    clone.starting.opens_drafts = false;
    let issue = world.issue();
    let said = world.starts(&clone, issue).unwrap();
    assert!(said.contains("the pushed branch alone"), "{said}");
    assert_eq!(world.on_the_remote(), [branch_of(issue)]);
    assert_eq!(world.fake.pull_requests(), [0; 0]);
    let head = clone.head();
    world.starts(&clone, issue).unwrap();
    assert_eq!(clone.head(), head);
    world.passes(3 * YOUNG_CLAIM.as_mins());
    let other = world.clone_of("two", Some(SECOND));
    let refused = world.starts(&other, issue).unwrap_err();
    assert!(refused.contains(FIRST), "{refused}");
    assert!(refused.contains("45 minutes ago"), "{refused}");
}

#[test]
fn a_draft_that_cannot_be_opened_leaves_nothing_and_the_next_try_works() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let other = world.clone_of("two", Some(SECOND));
    let issue = world.issue();
    for tree in [false, true] {
        let before = (clone.branches(), clone.branch(), clone.head());
        world
            .fake
            .hook_before("pr-create", "echo no drafts today >&2; exit 1");
        let refused = world
            .called(&clone, json!({"issue": issue, "tree": tree}))
            .unwrap_err();
        assert!(refused.contains("Nothing is left"), "{refused}");
        assert_eq!((clone.branches(), clone.branch(), clone.head()), before);
        assert!(!clone.tree_of(&branch_of(issue)).exists());
        assert_eq!(world.on_the_remote(), [""; 0]);
    }
    world.starts(&other, issue).unwrap();
    assert_eq!(world.fake.on_branch(&branch_of(issue)), [1]);
}

#[test]
fn a_tree_that_cannot_be_prepared_lets_the_issue_go() {
    let world = World::new();
    let mut clone = world.clone_of("one", Some(FIRST));
    clone.starting.prepare = Some(cannot_prepare);
    let issue = world.issue();
    let before = clone.branches();
    let refused = world
        .called(&clone, json!({"issue": issue, "tree": true}))
        .unwrap_err();
    assert!(refused.contains("no room for the packages"), "{refused}");
    assert_eq!(clone.branches(), before);
    assert_eq!(world.on_the_remote(), [""; 0]);
    world.starts(&clone, issue).unwrap();
}

#[test]
fn a_session_goes_on_with_a_start_that_stopped_right_after_the_push() {
    for session in [Some(FIRST), None] {
        let world = World::new();
        let clone = world.clone_of("one", session);
        let issue = world.issue();
        world.fake.hook_before(
            "pr-create",
            "printf '#!/bin/sh\\nexit 1\\n' > \"$FAKE_GH_ORIGIN/hooks/pre-receive\"; chmod +x \"$FAKE_GH_ORIGIN/hooks/pre-receive\"; exit 1",
        );
        let refused = world.starts(&clone, issue).unwrap_err();
        assert!(refused.contains("Ask again from this session"), "{refused}");
        assert_eq!(world.on_the_remote(), [branch_of(issue)]);
        world.remote_refuses_pushes(false);
        git(&clone.root, &["switch", "-q", "main"]);
        git(&clone.root, &["branch", "-q", "-D", &branch_of(issue)]);
        let said = world.starts(&clone, issue).unwrap();
        assert!(said.contains("The draft #1"), "{said}");
        assert_eq!(clone.branch(), branch_of(issue));
        assert_eq!(world.fake.head_of(1), clone.head());
    }
}

#[test]
fn a_claim_nobody_followed_up_lapses_and_the_answer_names_what_it_replaced() {
    let world = World::new();
    let first = world.clone_of("one", Some(FIRST));
    let second = world.clone_of("two", Some(SECOND));
    let issue = world.issue();
    world.starts(&first, issue).unwrap();
    let theirs = first.head();
    world.fake.run(&["pr", "close", "1"]);
    let said = world.starts(&second, issue);
    world.passes(YOUNG_CLAIM.as_mins());
    let said = said.or_else(|_| world.starts(&second, issue)).unwrap();
    assert!(said.contains(&theirs), "{said}");
    assert_eq!(world.fake.on_branch(&branch_of(issue)).len(), 2);
    let refused = world.starts(&first, issue).unwrap_err();
    assert!(refused.contains(SECOND), "{refused}");
}

#[test]
fn a_remote_that_refuses_the_push_leaves_the_checkout_where_it_was() {
    let world = World::new();
    let clone = world.clone_of("one", None);
    let issue = world.issue();
    let before = (clone.branches(), clone.branch());
    world.remote_refuses_pushes(true);
    let refused = world.starts(&clone, issue).unwrap_err();
    assert!(refused.contains("no room"), "{refused}");
    assert_eq!((clone.branches(), clone.branch()), before);
}

#[test]
fn an_account_that_may_not_push_gets_a_local_branch_that_holds_nothing() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let issue = world.issue();
    world.fake.viewer_has("READ");
    world.remote_refuses_pushes(true);
    let said = world.starts(&clone, issue).unwrap();
    assert!(said.contains("may not push"), "{said}");
    assert!(said.contains("holds nothing"), "{said}");
    assert_eq!(clone.branch(), branch_of(issue));
    assert_eq!(
        clone.head(),
        git(&clone.root, &["rev-parse", "origin/main"])
    );
    clone.commits("work.txt");
    let head = clone.head();
    world.starts(&clone, issue).unwrap();
    assert_eq!(clone.head(), head);
    assert_eq!(world.on_the_remote(), [""; 0]);
    assert_eq!(world.fake.pull_requests(), [0; 0]);
}

#[test]
fn a_program_that_would_take_the_issue_is_named_as_the_better_way() {
    let world = World::new();
    let mut clone = world.clone_of("one", Some(FIRST));
    clone.starting.issue_queues = vec![queue()];
    let ready = world.fake.issue_opened(TITLE, "", &[READY]);
    let not_ready = world.issue();
    let said = world.starts(&clone, ready).unwrap();
    assert!(
        said.contains(&format!("take github:o/r#{ready}")) && said.contains("issue-work"),
        "{said}"
    );
    assert_eq!(world.fake.on_branch(&branch_of(ready)), [1]);
    let said = world.starts(&clone, not_ready).unwrap();
    assert!(!said.contains("take github:"), "{said}");
}

#[test]
fn work_without_an_issue_is_started_under_its_title() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let other = world.clone_of("two", Some(SECOND));
    let titled = |title: &str| json!({ "title": title });
    world.called(&clone, titled(TITLE)).unwrap();
    assert_eq!(clone.branch(), "wf/mend-the-lamp");
    assert_eq!(world.fake.pr_file(1, "title"), TITLE);
    assert!(!world.fake.pr_file(1, "body").contains("Closes"));
    world.called(&clone, titled(TITLE)).unwrap();
    assert_eq!(world.fake.pull_requests(), [1]);
    let refused = world.called(&other, titled(TITLE)).unwrap_err();
    assert!(refused.contains(FIRST), "{refused}");
    let refused = world.called(&other, titled("mend: the lamp")).unwrap_err();
    assert!(refused.contains("give another title"), "{refused}");
    let long = "a very long title ".repeat(20);
    world.called(&other, titled(&long)).unwrap();
    assert!(other.branch().len() < 70, "{}", other.branch());
    for title in ["", " \n", "?!"] {
        let refused = world.called(&other, titled(title)).unwrap_err();
        assert!(refused.contains("letter or a digit"), "{refused}");
    }
}

#[test]
fn local_commits_on_the_branch_are_never_thrown_away() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let issue = world.issue();
    git(&clone.root, &["switch", "-q", "-c", &branch_of(issue)]);
    clone.commits("only-here.txt");
    git(&clone.root, &["switch", "-q", "main"]);
    let before = clone.branches();
    let refused = world.starts(&clone, issue).unwrap_err();
    assert!(refused.contains("no remote has"), "{refused}");
    assert_eq!(clone.branches(), before);
    assert_eq!(world.on_the_remote(), [""; 0]);
}

#[test]
fn an_empty_start_can_be_repeated_after_the_remote_branch_is_deleted() {
    for opens_drafts in [true, false] {
        let world = World::new();
        let mut clone = world.clone_of("one", Some(FIRST));
        clone.starting.opens_drafts = opens_drafts;
        let issue = world.issue();
        world.starts(&clone, issue).unwrap();
        let claim = clone.head();
        let branch = clone.branch();
        if opens_drafts {
            world.fake.run(&["pr", "close", "1"]);
        }
        git(&world.fake.origin, &["branch", "-D", &branch]);

        world.starts(&clone, issue).unwrap();

        assert_ne!(clone.head(), claim);
        assert_eq!(
            git(&world.fake.origin, &["rev-parse", &branch]),
            clone.head()
        );
        if opens_drafts {
            assert!(world.fake.is_draft(2));
            assert_eq!(world.fake.head_of(2), clone.head());
        } else {
            assert!(world.fake.pull_requests().is_empty());
        }
    }
}

#[test]
fn work_amended_into_the_start_claim_is_kept_after_the_remote_branch_is_deleted() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let issue = world.issue();
    world.starts(&clone, issue).unwrap();
    std::fs::write(clone.root.join("work.txt"), "work").unwrap();
    git(&clone.root, &["add", "work.txt"]);
    git(&clone.root, &["commit", "--amend", "--no-edit"]);
    let amended = clone.head();
    world.fake.run(&["pr", "close", "1"]);
    git(&world.fake.origin, &["branch", "-D", &clone.branch()]);

    let refused = world.starts(&clone, issue).unwrap_err();
    assert!(refused.contains("no remote has"), "{refused}");
    assert_eq!(clone.head(), amended);
    assert!(world.on_the_remote().is_empty());
}

#[test]
fn deleting_the_remote_branch_after_closing_a_draft_leaves_the_local_work_safe() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let issue = world.issue();
    world.starts(&clone, issue).unwrap();
    clone.commits("work.txt");
    git(&clone.root, &["push", "-q", "origin", "HEAD"]);
    let branch = clone.branch();
    let before = clone.branches();
    world.fake.run(&["pr", "close", "1"]);
    git(&world.fake.origin, &["branch", "-D", &branch]);
    assert_eq!(
        git(&clone.root, &["rev-parse", "@{upstream}"]),
        clone.head()
    );

    for tree in [false, true] {
        if tree {
            git(&clone.root, &["switch", "-q", "main"]);
        }
        let refused = world
            .called(&clone, json!({"issue": issue, "tree": tree}))
            .unwrap_err();
        assert!(refused.contains("no remote has"), "{refused}");
        assert_eq!(clone.branches(), before);
        assert!(world.on_the_remote().is_empty());
        assert_eq!(world.fake.pull_requests(), [1]);
    }
}

#[test]
fn a_session_in_a_units_work_tree_keeps_its_own_branch() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let issue = world.issue();
    let tree = clone.state_dir.join("work/unit-1-a1");
    let shown = tree.display().to_string();
    git(&clone.root, &["worktree", "add", "-q", "--detach", &shown]);
    let refused = world
        .called_in(&clone, &tree, json!({ "issue": issue }))
        .unwrap_err();
    assert!(refused.contains("works on a unit"), "{refused}");
    assert_eq!(world.on_the_remote(), [""; 0]);
}

#[test]
fn a_start_takes_an_issue_or_a_title() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    for arguments in [json!({}), json!({"issue": 1, "title": "x"})] {
        let refused = world.called(&clone, arguments).unwrap_err();
        assert!(
            refused.contains("either the issue's number or a title"),
            "{refused}"
        );
    }
    let link = json!({"issue": "https://github.com/o/r/issues/1"});
    let refused = world.called(&clone, link).unwrap_err();
    assert!(refused.contains("not a link"), "{refused}");
    let as_text = json!({"issue": world.issue().to_string()});
    world.called(&clone, as_text).unwrap();
}

#[test]
fn a_factory_that_pushes_to_a_fork_starts_there_and_opens_the_draft_on_the_project() {
    let world = World::new();
    let mut clone = world.clone_of("one", Some(FIRST));
    let fork = world.dir.path().join("fork.git");
    let (origin, shown) = (&world.fake.origin, fork.display().to_string());
    let place = world.dir.path();
    let cloned = ["clone", "-q", "--bare", origin.to_str().unwrap(), &shown];
    git(place, &cloned);
    world.fake.takes_from_fork("contributor", &fork);
    world.fake.viewer_has("READ");
    let address = "https://github.com/contributor/r.git";
    git(&clone.root, &["remote", "add", "mine", address]);
    git(
        &clone.root,
        &["config", &format!("url.{shown}.insteadOf"), address],
    );
    clone.starting.repo.fork = Some(String::from("mine"));
    let gh = Gh {
        project: Some(String::from("origin")),
        ..world.fake.shared()
    };
    let issue = world.issue();
    for again in [false, true] {
        let asked = json!({ "issue": issue });
        let said = world.called_with(&gh, &clone, &clone.root, asked).unwrap();
        assert!(said.contains("The draft #1"), "{said}");
        assert_eq!(said.contains("before"), again, "{said}");
    }
    assert_eq!(world.on_the_remote(), [""; 0]);
    let pushed = git(&fork, &["rev-parse", &branch_of(issue)]);
    assert_eq!(pushed, clone.head());
}

#[test]
fn a_title_another_account_wrote_is_not_copied_into_the_draft() {
    let world = World::new();
    let clone = world.clone_of("one", Some(FIRST));
    let issue = world.issue();
    world.fake.written(
        &format!("I_{issue}"),
        r#""author":{"login":"stranger","__typename":"User"},"editor":null,"lastEditedAt":null"#,
    );
    let gh = Gh {
        words_from: WordsFrom::SignedInAccount,
        ..world.fake.shared()
    };
    let asked = json!({ "issue": issue });
    world.called_with(&gh, &clone, &clone.root, asked).unwrap();
    let title = world.fake.pr_file(1, "title");
    assert_eq!(title, format!("Work on o/r#{issue}"));
}
