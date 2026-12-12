#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};

use jiff::{SignedDuration, Timestamp};
use lane::{
    ByKey, Clock, Cx, DEFAULT_GIT_LIMIT, Gh, Issue, Issues, LaneKind, MergeMethod, Merges, Mode,
    Outcome, Programs, PullRequest, Repo, Settled, Stop, TakeFailed, Took, YOUNG_CLAIM,
};
use machines::unit::State;
use store::Store;
use support::{GREETING, Harness, SessionPlan, ask, fix_and_gate, greeting_checks};
use tracker::{Claim, LabelFilter, NewFence, Outside, Probes, Tracker, Unit, Wait};
use uuid::Uuid;

const REPO: &str = "o/r";
const ISSUE_KIND: &str = "issue";
const TTL: SignedDuration = SignedDuration::from_mins(30);
const EVERY: SignedDuration = SignedDuration::from_mins(2);

struct FakeGh {
    state: PathBuf,
    program: PathBuf,
}

impl FakeGh {
    fn new(harness: &Harness) -> FakeGh {
        let state = harness.dir.path().join("gh");
        std::fs::create_dir_all(state.join("pr")).unwrap();
        std::fs::write(state.join("calls"), "").unwrap();
        let program = harness.dir.path().join("fake-gh");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/gh.sh");
        std::fs::write(
            &program,
            format!(
                "#!/bin/sh\nFAKE_GH_STATE='{}' FAKE_GH_ORIGIN='{}' exec bash '{}' \"$@\"\n",
                state.display(),
                harness.origin.display(),
                script.display()
            ),
        )
        .unwrap();
        let mut permissions = std::fs::metadata(&program).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(&program, permissions).unwrap();
        let gh = FakeGh { state, program };
        gh.now(harness.clock.now());
        gh
    }

    fn now(&self, now: Timestamp) {
        std::fs::write(self.state.join("now"), now.to_string()).unwrap();
    }

    fn gh(&self) -> Gh {
        Gh {
            program: self.program.clone(),
            ..Gh::default()
        }
    }

    fn run(&self, args: &[&str]) -> String {
        let ran = std::process::Command::new(&self.program)
            .args(args)
            .output()
            .unwrap();
        assert!(ran.status.success(), "gh {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn called(&self, start: &str) -> usize {
        std::fs::read_to_string(self.state.join("calls"))
            .unwrap()
            .lines()
            .filter(|call| call.starts_with(start))
            .count()
    }

    fn pull_requests(&self) -> Vec<u64> {
        let mut found: Vec<u64> = std::fs::read_dir(self.state.join("pr"))
            .unwrap()
            .map(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .parse()
                    .unwrap()
            })
            .collect();
        found.sort_unstable();
        found
    }

    fn pr_file(&self, number: u64, file: &str) -> String {
        std::fs::read_to_string(self.state.join("pr").join(number.to_string()).join(file))
            .unwrap_or_default()
            .trim()
            .to_owned()
    }

    fn is_draft(&self, number: u64) -> bool {
        self.state
            .join("pr")
            .join(number.to_string())
            .join("draft")
            .exists()
    }

    fn on_branch(&self, branch: &str) -> Vec<u64> {
        self.pull_requests()
            .into_iter()
            .filter(|number| self.pr_file(*number, "branch") == branch)
            .collect()
    }
}

struct Machine {
    root: PathBuf,
    state_dir: PathBuf,
    db: PathBuf,
}

impl Machine {
    fn first(harness: &Harness) -> Machine {
        Machine {
            root: harness.root.clone(),
            state_dir: harness.state_dir.clone(),
            db: harness.db.clone(),
        }
    }

    fn another(harness: &Harness, name: &str) -> Machine {
        support::git(
            harness.dir.path(),
            &["clone", "-q", harness.origin.to_str().unwrap(), name],
        );
        let state_dir = harness.dir.path().join(format!("{name}-state"));
        std::fs::create_dir_all(&state_dir).unwrap();
        Machine {
            root: harness.dir.path().join(name),
            db: state_dir.join("state.db"),
            state_dir,
        }
    }

    fn store(&self) -> Store {
        Store::open(&self.db, Uuid::from_u128(support::STORE_ID)).unwrap()
    }

    fn repo(&self) -> Repo {
        Repo::new(&self.root)
    }

    fn units(&self) -> Vec<Unit> {
        Tracker::new(&mut self.store()).list(None).unwrap()
    }

    fn unit_under(&self, number: u64) -> Option<Unit> {
        self.units()
            .into_iter()
            .rev()
            .find(|unit| unit.key.as_deref() == Some(key(number).as_str()))
    }

    fn take(
        &self,
        gh: &Gh,
        number: u64,
        now: Timestamp,
        tree: Option<&Path>,
    ) -> Result<Option<Claim>, TakeFailed> {
        let repo = self.repo();
        let key = key(number);
        lane::take_by_key(
            &mut self.store(),
            &[issue_kind(gh, &[number])],
            &ByKey {
                key: &key,
                holder: "owner-session",
                ttl: TTL,
                now,
                max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
                repo: &repo,
                git_limit: DEFAULT_GIT_LIMIT,
                tree,
                gh,
            },
        )
    }

    fn work(
        &self,
        harness: &Harness,
        gh: &Gh,
        listed: &[u64],
        programs: &Programs,
        mode: Mode,
    ) -> Vec<Settled> {
        let mut store = self.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.repo = self.repo();
        setup.state_dir = self.state_dir.clone();
        setup.settings.gh = gh.clone();
        setup.kind = Some(issue_kind(gh, listed));
        lane::work(&mut setup, programs, mode).unwrap()
    }
}

fn issue_branch(number: u64) -> String {
    tracker::branch_from_key(&key(number))
}

fn key(number: u64) -> String {
    lane::issue_key(REPO, number)
}

fn issue(number: u64) -> Issue {
    Issue {
        number,
        title: format!("issue {number}"),
        body: format!("what issue {number} asks for"),
        state: String::from("OPEN"),
        url: format!("https://github.test/{REPO}/issues/{number}"),
        labels: Vec::new(),
        assignees: Vec::new(),
    }
}

fn issue_kind(gh: &Gh, numbers: &[u64]) -> LaneKind {
    let gh = gh.clone();
    let numbers = numbers.to_vec();
    LaneKind::new("issues", move |take| {
        let handed_back = take.queued(&LabelFilter::default())?;
        if let Took::Claimed(_) = handed_back {
            return Ok(handed_back);
        }
        let issues = Issues::new(&gh, take.checkout(), REPO);
        let listed: Vec<Issue> = numbers.iter().copied().map(issue).collect();
        let listed = issues.take_first(
            take,
            listed.iter().map(|issue| issues.outside(issue, ISSUE_KIND)),
        )?;
        Ok(match listed {
            Took::Nothing(Wait::Empty) => handed_back,
            listed => listed,
        })
    })
}

fn works(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    Ok(Outcome::Finished {
        note: format!("worked {} in {}", unit.title, workspace.path.display()),
    })
}

fn just_works() -> Programs {
    Programs::new().with(ISSUE_KIND, works)
}

fn remote_tip(harness: &Harness, branch: &str) -> Option<String> {
    let listed = support::git(
        &harness.origin,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            &format!("refs/heads/{branch}"),
        ],
    );
    (!listed.is_empty()).then_some(listed)
}

fn in_history(harness: &Harness, commit: &str, tip: &str) -> bool {
    support::git(&harness.root, &["fetch", "-q", "origin"]);
    let ran = std::process::Command::new("git")
        .args(["merge-base", "--is-ancestor", commit, tip])
        .current_dir(&harness.root)
        .output()
        .unwrap();
    assert!(matches!(ran.status.code(), Some(0 | 1)), "{ran:?}");
    ran.status.success()
}

fn claim_commit(dir: &Path, number: u64, on: &str, at: Timestamp) -> String {
    let date = format!("@{} +0000", at.as_second());
    let message = format!(
        "Take {REPO}#{number}\n\n{}: {}",
        lane::CLAIM_TRAILER,
        key(number)
    );
    let output = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=elsewhere",
            "-c",
            "user.email=elsewhere@localhost",
            "commit-tree",
            &format!("{on}^{{tree}}"),
            "-p",
            on,
            "-m",
            &message,
        ])
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn fenced_claim_without_a_push(harness: &Harness, number: u64) -> (Claim, String) {
    let claim = claim_commit(&harness.root, number, "origin/main", harness.clock.now());
    let issues = Issues::new(&Gh::default(), &harness.root, REPO);
    let outside: Outside = issues.outside(&issue(number), ISSUE_KIND);
    let claimed = Tracker::new(&mut harness.store())
        .claim_outside_fenced(
            "lane",
            TTL,
            harness.clock.now(),
            &outside,
            &NewFence {
                repo: String::from(REPO),
                issue: number,
                claim: claim.clone(),
            },
        )
        .unwrap()
        .unwrap();
    (claimed, claim)
}

fn hand_run_pull_request(harness: &Harness, gh: &FakeGh, number: u64) {
    let branch = "t3/by-hand";
    support::git(&harness.root, &["branch", "-f", branch, "origin/main"]);
    support::git(&harness.root, &["push", "-q", "origin", branch]);
    gh.run(&[
        "pr",
        "create",
        "--head",
        branch,
        "--base",
        "main",
        "--title",
        "by hand",
        "--body",
        &format!("Closes {REPO}#{number}"),
    ]);
}

#[test]
fn two_machines_taking_one_issue_at_once_leave_exactly_one_holder() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    let gh = fake.gh();
    let machines = [
        Machine::first(&harness),
        Machine::another(&harness, "second"),
    ];
    let now = harness.clock.now();
    for number in 1..=6 {
        let barrier = Arc::new(Barrier::new(2));
        let took: Vec<Result<Option<Claim>, String>> = std::thread::scope(|scope| {
            let handles: Vec<_> = machines
                .iter()
                .map(|machine| {
                    let barrier = barrier.clone();
                    let gh = gh.clone();
                    scope.spawn(move || {
                        barrier.wait();
                        machine
                            .take(&gh, number, now, None)
                            .map_err(|error| error.to_string())
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect()
        });
        let held: Vec<usize> = took
            .iter()
            .enumerate()
            .filter(|(_, took)| matches!(took, Ok(Some(_))))
            .map(|(at, _)| at)
            .collect();
        assert_eq!(held.len(), 1, "issue {number}: {took:?}");
        let (winner, loser) = (&machines[held[0]], &machines[1 - held[0]]);
        let refused = took[1 - held[0]].as_ref().unwrap_err();
        assert!(
            refused.contains(&issue_branch(number)) || refused.contains(&key(number)),
            "{refused}"
        );
        let unit = winner.unit_under(number).unwrap();
        assert_eq!(unit.state, State::Claimed);
        let fence = tracker::fence_of(winner.store().sql(), unit.id)
            .unwrap()
            .unwrap();
        let tip = remote_tip(&harness, &fence.branch).unwrap();
        assert_eq!(tip, fence.claim);
        assert!(
            loser
                .unit_under(number)
                .is_none_or(|unit| unit.state == State::Dropped),
            "{:?}",
            loser.units()
        );
        let opened = fake.on_branch(&fence.branch);
        assert_eq!(opened.len(), 1, "issue {number}");
        assert!(fake.is_draft(opened[0]));
        assert_eq!(
            fence.pull_request.unwrap().number,
            opened[0],
            "the winner recorded the pull request it opened"
        );
        assert!(
            fake.pr_file(opened[0], "body")
                .lines()
                .any(|line| line == format!("Closes {REPO}#{number}")),
            "{}",
            fake.pr_file(opened[0], "body")
        );
    }
}

#[test]
fn a_lane_passes_over_an_issue_with_someone_elses_pull_request_and_works_the_next() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    hand_run_pull_request(&harness, &fake, 1);
    let machine = Machine::first(&harness);
    let settled = machine.work(
        &harness,
        &fake.gh(),
        &[1, 2],
        &just_works(),
        Mode::UntilEmpty,
    );
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Finished { .. })),
        "{settled:?}"
    );
    assert!(machine.unit_under(1).is_none(), "{:?}", machine.units());
    assert_eq!(machine.unit_under(2).unwrap().state, State::Done);
    let opened = fake.on_branch(&issue_branch(2));
    assert_eq!(opened, vec![2]);
    assert_eq!(
        fake.pr_file(2, "state"),
        "CLOSED",
        "a unit that finishes without landing through its draft closes it"
    );
    assert_eq!(fake.pr_file(1, "state"), "OPEN");
}

#[test]
fn an_owners_take_of_an_issue_with_an_open_pull_request_is_refused_naming_it_and_its_age() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    hand_run_pull_request(&harness, &fake, 3);
    harness.clock.advance(SignedDuration::from_hours(2));
    let machine = Machine::first(&harness);
    let refused = machine
        .take(&fake.gh(), 3, harness.clock.now(), None)
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains(
            "pull request #1 (https://github.test/o/r/pull/1), opened 2 hours ago from t3/by-hand"
        ),
        "{refused}"
    );
    assert!(
        refused.contains("close that pull request to let the issue go"),
        "{refused}"
    );
    assert!(machine.units().is_empty());
    assert_eq!(remote_tip(&harness, &issue_branch(3)), None);
}

#[test]
fn a_run_after_a_crash_between_the_claim_and_the_push_pushes_the_fence_before_any_work() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    let (claimed, claim) = fenced_claim_without_a_push(&harness, 4);
    let machine = Machine::first(&harness);
    let settled = machine.work(&harness, &fake.gh(), &[], &just_works(), Mode::Once);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Finished { .. })),
        "{settled:?}"
    );
    assert_eq!(remote_tip(&harness, &issue_branch(4)), Some(claim));
    assert_eq!(fake.on_branch(&issue_branch(4)), vec![1]);
    assert_eq!(fake.called("pr create"), 1);
    assert_eq!(
        Tracker::new(&mut harness.store())
            .show(claimed.unit.id)
            .unwrap()
            .0
            .state,
        State::Done
    );
}

#[test]
fn a_run_whose_fence_another_machine_took_meanwhile_drops_its_unit_and_does_no_work() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    let (claimed, claim) = fenced_claim_without_a_push(&harness, 5);
    let elsewhere = Machine::another(&harness, "second");
    elsewhere
        .take(&fake.gh(), 5, harness.clock.now(), None)
        .unwrap()
        .unwrap();
    let machine = Machine::first(&harness);
    let settled = machine.work(&harness, &fake.gh(), &[], &just_works(), Mode::Once);
    assert_eq!(settled[0].outcome_name(), "fence_lost", "{settled:?}");
    let note = format!("{:?}", settled[0].settle);
    assert!(note.contains("open pull request #1"), "{note}");
    let unit = Tracker::new(&mut harness.store())
        .show(claimed.unit.id)
        .unwrap();
    assert_eq!(unit.0.state, State::Dropped);
    let events: Vec<String> = unit.1.iter().map(|row| row.event.to_string()).collect();
    assert_eq!(
        events[events.len() - 2..],
        ["release", "drop"],
        "{events:?}"
    );
    assert!(support::effects(&harness).is_empty(), "no step ran");
    let tip = remote_tip(&harness, &issue_branch(5)).unwrap();
    assert!(!in_history(&harness, &claim, &tip));
}

#[test]
fn a_run_after_a_crash_between_the_push_and_the_pull_request_opens_it_once() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    let (_, claim) = fenced_claim_without_a_push(&harness, 6);
    support::git(
        &harness.root,
        &[
            "push",
            "-q",
            "origin",
            &format!("{claim}:refs/heads/{}", issue_branch(6)),
        ],
    );
    let (_, second) = fenced_claim_without_a_push(&harness, 7);
    support::git(
        &harness.root,
        &[
            "push",
            "-q",
            "origin",
            &format!("{second}:refs/heads/{}", issue_branch(7)),
        ],
    );
    fake.run(&[
        "pr",
        "create",
        "--draft",
        "--head",
        &issue_branch(7),
        "--base",
        "main",
        "--title",
        "issue 7",
        "--body",
        &format!("Closes {REPO}#7"),
    ]);
    let machine = Machine::first(&harness);
    let settled = machine.work(&harness, &fake.gh(), &[], &just_works(), Mode::UntilEmpty);
    assert_eq!(settled.len(), 2, "{settled:?}");
    assert!(
        settled
            .iter()
            .all(|settled| matches!(settled.ended, Ok(Outcome::Finished { .. }))),
        "{settled:?}"
    );
    assert_eq!(fake.on_branch(&issue_branch(6)).len(), 1);
    assert_eq!(
        fake.on_branch(&issue_branch(7)),
        vec![1],
        "the draft opened before the crash is kept"
    );
    assert_eq!(fake.called("pr create"), 2);
    assert_eq!(remote_tip(&harness, &issue_branch(6)), Some(claim));
}

#[test]
fn a_branch_whose_pull_request_was_closed_is_taken_over_by_exactly_one_of_two_takers() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    let gh = fake.gh();
    let first_holder = Machine::another(&harness, "first-holder");
    fake.now(harness.clock.now() + SignedDuration::from_secs(20));
    first_holder
        .take(&gh, 8, harness.clock.now(), None)
        .unwrap()
        .unwrap();
    let old_tip = remote_tip(&harness, &issue_branch(8)).unwrap();
    fake.run(&["pr", "close", "1"]);
    harness.clock.advance(SignedDuration::from_mins(1));
    fake.now(harness.clock.now() + SignedDuration::from_secs(20));
    let machines = [
        Machine::first(&harness),
        Machine::another(&harness, "second"),
    ];
    let now = harness.clock.now();
    let barrier = Arc::new(Barrier::new(2));
    let took: Vec<Result<Option<Claim>, String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = machines
            .iter()
            .map(|machine| {
                let barrier = barrier.clone();
                let gh = gh.clone();
                scope.spawn(move || {
                    barrier.wait();
                    machine
                        .take(&gh, 8, now, None)
                        .map_err(|error| error.to_string())
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    let held: Vec<usize> = took
        .iter()
        .enumerate()
        .filter(|(_, took)| matches!(took, Ok(Some(_))))
        .map(|(at, _)| at)
        .collect();
    assert_eq!(held.len(), 1, "{took:?}");
    let winner = &machines[held[0]];
    let unit = winner.unit_under(8).unwrap();
    let fence = tracker::fence_of(winner.store().sql(), unit.id)
        .unwrap()
        .unwrap();
    let tip = remote_tip(&harness, &issue_branch(8)).unwrap();
    assert_eq!(tip, fence.claim);
    assert!(
        !in_history(&harness, &old_tip, &tip),
        "the takeover replaced the closed branch"
    );
    assert_eq!(fake.on_branch(&issue_branch(8)), vec![1, 2]);
    assert_eq!(fake.pr_file(2, "state"), "OPEN");
}

#[test]
fn a_young_claim_with_no_pull_request_yet_is_left_alone_and_an_old_one_is_taken_over() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    let elsewhere = Machine::another(&harness, "elsewhere");
    let young = claim_commit(&elsewhere.root, 9, "origin/main", harness.clock.now());
    support::git(
        &elsewhere.root,
        &[
            "push",
            "-q",
            "origin",
            &format!("{young}:refs/heads/{}", issue_branch(9)),
        ],
    );
    harness.clock.advance(SignedDuration::from_mins(3));
    let machine = Machine::first(&harness);
    let refused = machine
        .take(&fake.gh(), 9, harness.clock.now(), None)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("has no pull request yet"), "{refused}");
    assert!(refused.contains("3 minutes ago"), "{refused}");
    assert_eq!(machine.unit_under(9).unwrap().state, State::Dropped);
    assert_eq!(remote_tip(&harness, &issue_branch(9)), Some(young.clone()));
    harness.clock.advance(YOUNG_CLAIM);
    fake.now(harness.clock.now());
    let claim = machine
        .take(&fake.gh(), 9, harness.clock.now(), None)
        .unwrap()
        .unwrap();
    let fence = tracker::fence_of(machine.store().sql(), claim.unit.id)
        .unwrap()
        .unwrap();
    let tip = remote_tip(&harness, &issue_branch(9)).unwrap();
    assert_eq!(tip, fence.claim);
    assert!(!in_history(&harness, &young, &tip));
    assert_eq!(fake.on_branch(&issue_branch(9)), vec![1]);
}

fn session_tree(harness: &Harness, name: &str, branch: Option<&str>) -> PathBuf {
    let tree = harness.dir.path().join(name);
    let path = tree.to_str().unwrap();
    match branch {
        Some(branch) => support::git(
            &harness.root,
            &["worktree", "add", "-q", "-b", branch, path, "origin/main"],
        ),
        None => support::git(
            &harness.root,
            &["worktree", "add", "-q", "--detach", path, "origin/main"],
        ),
    };
    std::fs::write(tree.join("notes.txt"), "work begun before the take\n").unwrap();
    support::git(&tree, &["add", "notes.txt"]);
    support::git(&tree, &["commit", "-q", "-m", "work begun before the take"]);
    tree
}

fn owners_take_keeps_earlier_work_under_the_claim(branch: Option<&str>, number: u64) {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    let tree = session_tree(&harness, "session", branch);
    let earlier = support::git(&tree, &["rev-parse", "HEAD"]);
    let machine = Machine::first(&harness);
    let claim = machine
        .take(&fake.gh(), number, harness.clock.now(), Some(&tree))
        .unwrap()
        .unwrap();
    let fence = tracker::fence_of(machine.store().sql(), claim.unit.id)
        .unwrap()
        .unwrap();
    let issue_branch = issue_branch(number);
    assert_eq!(
        support::git(&tree, &["rev-parse", "--abbrev-ref", "HEAD"]),
        issue_branch
    );
    assert_eq!(support::git(&tree, &["rev-parse", "HEAD"]), fence.claim);
    assert_eq!(support::git(&tree, &["rev-parse", "HEAD^"]), earlier);
    assert_eq!(
        support::git(&tree, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
        format!("origin/{issue_branch}")
    );
    assert_eq!(remote_tip(&harness, &issue_branch), Some(fence.claim));
    if let Some(branch) = branch {
        assert_eq!(
            remote_tip(&harness, branch),
            None,
            "the session's own branch never reaches the remote"
        );
    }
}

#[test]
fn an_owners_session_in_a_detached_tree_is_switched_onto_the_fence_with_its_commit_kept() {
    owners_take_keeps_earlier_work_under_the_claim(None, 10);
}

#[test]
fn an_owners_session_on_a_branch_never_pushed_is_switched_onto_the_fence_with_its_commit_kept() {
    owners_take_keeps_earlier_work_under_the_claim(Some("t3/thread"), 11);
}

fn lands_by_pull_request(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                title: String::from("fix the greeting"),
                body: String::from("Make the greeting say hello, world."),
                merges: Merges::Owner,
                method: MergeMethod::Squash,
                fix: ask("Fix what the pull request needs."),
                gate: greeting_checks(),
                rounds: 3,
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn work_with_probes(harness: &Harness, fake: &FakeGh, programs: &Programs) -> Vec<Settled> {
    let probes = lane::pull_request_probes(&fake.gh(), &harness.root, EVERY);
    let clock = harness.clock.clone();
    let run_probes = |store: &mut Store| {
        Probes::new(store)
            .run_due(&probes, &|| clock.now())
            .unwrap();
    };
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.gh = fake.gh();
    setup.settings.probes = probes.iter().map(|probe| probe.name.clone()).collect();
    setup.settings.poll = EVERY;
    setup.between_polls = Some(&run_probes);
    setup.kind = Some(issue_kind(&fake.gh(), &[12]));
    lane::work(&mut setup, programs, Mode::UntilEmpty).unwrap()
}

#[test]
fn an_issue_unit_lands_through_the_draft_its_take_opened() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    harness.plan(SessionPlan::done("hello, world"));
    let programs = Programs::new().with(ISSUE_KIND, lands_by_pull_request);
    let settled = work_with_probes(&harness, &fake, &programs);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert_eq!(
        fake.pull_requests(),
        vec![1],
        "the draft is the pull request it lands through"
    );
    assert!(
        !fake.is_draft(1),
        "landing marks the draft ready for review"
    );
    let body = fake.pr_file(1, "body");
    assert!(
        body.starts_with("Make the greeting say hello, world."),
        "{body}"
    );
    assert!(body.lines().any(|line| line == "Closes o/r#12"), "{body}");
    fake.run(&["pr", "merge", "1", "--squash"]);
    harness.clock.advance(EVERY);
    let settled = work_with_probes(&harness, &fake, &programs);
    let Ok(Outcome::Landed(landed)) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert_eq!(landed.commit(), support::remote_head(&harness));
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
    assert_eq!(fake.called("pr create"), 1);
}

#[test]
fn an_issue_unit_landed_by_a_push_closes_the_draft_its_take_opened() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    harness.plan(SessionPlan::done("hello, world"));
    let machine = Machine::first(&harness);
    let programs = Programs::new().with(ISSUE_KIND, support::fix_and_check);
    let settled = machine.work(&harness, &fake.gh(), &[13], &programs, Mode::Once);
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Landed(_))),
        "{settled:?}"
    );
    assert_eq!(support::remote_file(&harness, GREETING), "hello, world");
    assert_eq!(fake.pr_file(1, "state"), "CLOSED");
    assert_eq!(fake.called("pr ready"), 0);
}

#[test]
fn an_issue_closed_since_it_was_listed_is_not_taken() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    std::fs::write(fake.state.join("closed_issues"), "14\n").unwrap();
    let machine = Machine::first(&harness);
    let refused = machine
        .take(&fake.gh(), 14, harness.clock.now(), None)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("is closed"), "{refused}");
    let settled = machine.work(&harness, &fake.gh(), &[14], &just_works(), Mode::UntilEmpty);
    assert!(settled.is_empty(), "{settled:?}");
    assert!(machine.units().is_empty());
    assert_eq!(remote_tip(&harness, &issue_branch(14)), None);
}

fn looks_then_hands_back(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    cx.workspace()?;
    Ok(Outcome::HandedBack {
        why: String::from("the owner went to bed"),
    })
}

fn names_its_branch(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    Ok(Outcome::Finished {
        note: format!("worked on {}", workspace.branch),
    })
}

#[test]
fn an_owners_session_lets_go_of_the_branch_and_a_lane_works_on_the_same_name() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    let tree = session_tree(&harness, "session", Some("t3/thread"));
    let machine = Machine::first(&harness);
    let claim = machine
        .take(&fake.gh(), 15, harness.clock.now(), Some(&tree))
        .unwrap()
        .unwrap();
    let branch = issue_branch(15);
    assert_eq!(
        support::git(&tree, &["rev-parse", "--abbrev-ref", "HEAD"]),
        branch
    );
    let head = support::git(&tree, &["rev-parse", "HEAD"]);
    let taken = lane::TakenBy {
        holder: String::from("owner-session"),
        checkout: tree.clone(),
        ids: lane::SessionIds {
            session: Some(String::from("claude-test")),
            thread: Some(String::from("test")),
            t3_home: None,
        },
        handover: Arc::new(lane::Handover::new()),
    };
    let mut store = machine.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.gh = fake.gh();
    setup.taken_by = Some(taken);
    let settled = lane::run(&mut setup, looks_then_hands_back, &claim);
    assert!(
        matches!(settled.ended, Ok(Outcome::HandedBack { .. })),
        "{settled:?}"
    );
    drop(store);
    assert_eq!(
        support::git(&tree, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "HEAD",
        "the owner's tree came off the branch"
    );
    assert_eq!(support::git(&tree, &["rev-parse", "HEAD"]), head);
    assert_eq!(support::git(&tree, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_to_string(tree.join("notes.txt")).unwrap(),
        "work begun before the take\n"
    );
    let settled = machine.work(
        &harness,
        &fake.gh(),
        &[15],
        &Programs::new().with(ISSUE_KIND, names_its_branch),
        Mode::UntilEmpty,
    );
    let worked: Vec<_> = settled
        .iter()
        .filter(|settled| settled.unit == claim.unit.id)
        .collect();
    assert_eq!(worked.len(), 1, "{settled:?}");
    assert!(
        matches!(&worked[0].ended, Ok(Outcome::Finished { note }) if *note == format!("worked on {branch}")),
        "{settled:?}"
    );
    assert_eq!(
        support::git(&tree, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "HEAD"
    );
    assert_eq!(support::git(&tree, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        std::fs::read_to_string(tree.join("notes.txt")).unwrap(),
        "work begun before the take\n"
    );
    assert_eq!(fake.on_branch(&branch).len(), 1);
}

#[test]
fn a_lane_takes_the_branch_off_a_tree_it_does_not_own_and_leaves_the_tree_be() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    let tree = session_tree(&harness, "session", None);
    let machine = Machine::first(&harness);
    let claim = machine
        .take(&fake.gh(), 16, harness.clock.now(), Some(&tree))
        .unwrap()
        .unwrap();
    let head = support::git(&tree, &["rev-parse", "HEAD"]);
    Tracker::new(&mut machine.store())
        .release(
            claim.unit.id,
            claim.attempt,
            "the session's server died",
            harness.clock.now(),
        )
        .unwrap();
    let settled = machine.work(
        &harness,
        &fake.gh(),
        &[16],
        &Programs::new().with(ISSUE_KIND, names_its_branch),
        Mode::UntilEmpty,
    );
    assert!(
        settled.iter().any(|settled| settled.unit == claim.unit.id
            && matches!(&settled.ended, Ok(Outcome::Finished { .. }))),
        "{settled:?}"
    );
    assert!(
        tree.join(".git").exists(),
        "the owner's tree is still there"
    );
    assert_eq!(
        support::git(&tree, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "HEAD"
    );
    assert_eq!(support::git(&tree, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        std::fs::read_to_string(tree.join("notes.txt")).unwrap(),
        "work begun before the take\n"
    );
}
