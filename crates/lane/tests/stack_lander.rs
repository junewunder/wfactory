#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/signing.rs"]
mod signing;

mod support;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use jiff::SignedDuration;
use jobs::{JobId, Jobs, Request};
use lane::{
    BEING_CHECKED_FOR, BEING_CHECKED_REFS, Check, Clock, Cx, EarlierPasses, Gated,
    HANDED_OVER_STATUS, HandedOver, Repo, ResolveFn, Resolver, RunCheck, SAID_AGAIN_EVERY,
    STACK_LANDER_RUNS_REFS, STACK_LANDER_STATUS, Said, StackChecks, StackGate, StackLander,
    StackLanderSeen, StackRound, ToGate, Verdict, WhenRedAtBase, WordsFrom,
};
use machines::Machine;
use os::{How, Observed};
use support::crash_points::{at_every_chosen_point, pass_a_point, remember};
use support::fake_gh::FakeGh;
use support::owner_session::OwnerSession;
use support::{Harness, SessionPlan, captured, exited, run_check};

const GATE: &str = "gate/passes";
const BAD: &str = "bad.txt";
const LIST: &str = "list.txt";
const DOES_NOT_COMPILE: &str = "broken.txt";
const QUICK_CHECK_SAYS: &str = "error: this file does not compile";
const FAILED_TEST: &str = "tests/files.rs: fit_together";
const GATE_SAYS: &str = "assertion failed: the files do not fit together";

struct Stacks {
    harness: Harness,
    gh: FakeGh,
    writer: PathBuf,
    gated: Rc<RefCell<Vec<String>>>,
    checked_quickly: RefCell<Vec<Vec<u64>>>,
    fails: Cell<fn(&Path) -> bool>,
    fails_quickly: Cell<fn(&Path) -> bool>,
    flaky_gates: Cell<&'static [usize]>,
    names_the_failed_test: Cell<bool>,
    ran_the_named_test_on: RefCell<Vec<Vec<u64>>>,
    killed_in_the_full_check: Cell<Option<u64>>,
}

fn does_not_compile(tree: &Path) -> bool {
    tree.join(DOES_NOT_COMPILE).exists()
}

fn holds_bad(tree: &Path) -> bool {
    tree.join(BAD).exists()
}

impl Stacks {
    fn new() -> Stacks {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        gh.notices_pushed_merges();
        let writer = harness.dir.path().join("writer");
        support::seeded::clone_in(harness.dir.path(), "writer");
        Stacks {
            harness,
            gh,
            writer,
            gated: Rc::default(),
            checked_quickly: RefCell::default(),
            fails: Cell::new(holds_bad),
            fails_quickly: Cell::new(does_not_compile),
            flaky_gates: Cell::new(&[]),
            names_the_failed_test: Cell::new(false),
            ran_the_named_test_on: RefCell::default(),
            killed_in_the_full_check: Cell::new(None),
        }
    }

    fn pushes(&self, branch: &str, from: &str, file: &str, content: &str) -> String {
        self.pushes_change(branch, from, file, |path| {
            std::fs::write(path, content).unwrap();
        })
    }

    fn pushes_change(
        &self,
        branch: &str,
        from: &str,
        file: &str,
        change: impl Fn(&Path),
    ) -> String {
        support::git(&self.writer, &["checkout", "-q", "-B", branch, from]);
        change(&self.writer.join(file));
        support::git(&self.writer, &["add", "-A"]);
        support::git(&self.writer, &["commit", "-q", "-m", file]);
        support::git(&self.writer, &["push", "-q", "origin", branch]);
        support::git(&self.writer, &["rev-parse", "HEAD"])
    }

    fn opens(&self, branch: &str, file: &str, content: &str) -> (u64, String) {
        let from = support::git(&self.writer, &["rev-parse", "origin/main"]);
        let head = support::commits_straight_to(&self.harness.origin, branch, &from, file, content);
        (self.gh.opened(branch, file), head)
    }

    fn opens_deleting(&self, branch: &str, file: &str) -> (u64, String) {
        let head = self.pushes_change(branch, "origin/main", file, |path| {
            std::fs::remove_file(path).unwrap();
        });
        (self.gh.opened(branch, file), head)
    }

    fn finishes(&self, file: &str) -> u64 {
        self.finishes_with(file, "text")
    }

    fn finishes_with(&self, file: &str, content: &str) -> u64 {
        let (number, head) = self.opens(&format!("wf/{file}"), file, content);
        self.gh.has_status(&head, GATE, "success");
        number
    }

    fn starts_a_list(&self) {
        support::push_elsewhere(&self.harness.origin, LIST, "first\n");
        support::git(&self.writer, &["fetch", "-q", "origin"]);
    }

    fn finishes_adding(&self, line: &str) -> (u64, String) {
        let (number, head) = self.opens(&format!("wf/{line}"), LIST, &format!("first\n{line}\n"));
        self.gh.has_status(&head, GATE, "success");
        (number, head)
    }

    fn lander_with(&self, resolve: ResolveFn) -> StackLander {
        self.lander()
            .resolve_with(vec![Resolver::new("list", [LIST], resolve).unwrap()])
    }

    fn landed_file(&self, file: &str) -> String {
        support::git(&self.harness.origin, &["show", &format!("main:{file}")])
    }

    fn finishes_parts(&self, parts: u64, bad: Option<u64>) {
        for number in 1..=parts {
            let file = if bad == Some(number) {
                String::from(BAD)
            } else {
                format!("part-{number}.txt")
            };
            assert_eq!(self.finishes(&file), number);
        }
    }

    fn lander(&self) -> StackLander {
        StackLander::new(
            self.gh.shared(),
            Repo::new(&self.harness.root),
            &self.harness.state_dir,
            GATE,
        )
        .home(Some(self.harness.dir.path().to_path_buf()))
    }

    fn gate(&self, asked: &ToGate<'_>) -> Gated {
        let status = support::git(asked.tree, &["status", "--porcelain=v2", "--branch"]);
        let (branch, changed): (Vec<&str>, Vec<&str>) =
            status.lines().partition(|line| line.starts_with("# "));
        assert!(
            branch.contains(&format!("# branch.oid {}", asked.commit).as_str()),
            "{status}"
        );
        assert!(changed.is_empty(), "{status}");
        if asked.check == StackGate::Quick {
            let on = asked.pull_requests.to_vec();
            self.checked_quickly.borrow_mut().push(on);
            return if self.fails_quickly.get()(asked.tree) {
                Gated::Failed {
                    why: String::from("exit code 101"),
                    output: format!("{QUICK_CHECK_SAYS}\n"),
                    failed_tests: Vec::new(),
                }
            } else {
                Gated::Passed { job: JobId(1) }
            };
        }
        let flaked = if asked.check == StackGate::NamedTests {
            assert_eq!(asked.tests, [FAILED_TEST]);
            let on = asked.pull_requests.to_vec();
            self.ran_the_named_test_on.borrow_mut().push(on);
            false
        } else {
            self.gated.borrow_mut().push(asked.commit.to_owned());
            self.flaky_gates.get().contains(&self.gates())
        };
        let breaks_a_test = flaked || self.fails.get()(asked.tree);
        if breaks_a_test || self.fails_quickly.get()(asked.tree) {
            Gated::Failed {
                why: String::from("exit code 101"),
                output: format!("compiling {}\n{GATE_SAYS}\n", asked.tree.display()),
                failed_tests: if breaks_a_test && self.names_the_failed_test.get() {
                    vec![String::from(FAILED_TEST)]
                } else {
                    Vec::new()
                },
            }
        } else {
            Gated::Passed { job: JobId(1) }
        }
    }

    fn round_of(&self, lander: &mut StackLander) -> StackRound {
        lander
            .round(&mut |asked: &ToGate<'_>| Ok::<_, lane::Error>(self.gate(asked)))
            .unwrap()
    }

    fn hands_over(&self, number: u64) -> Result<HandedOver, String> {
        self.hands_over_at(number, jiff::Timestamp::UNIX_EPOCH)
    }

    fn hands_over_at(&self, number: u64, now: jiff::Timestamp) -> Result<HandedOver, String> {
        let repo = Repo::new(&self.harness.root);
        lane::hand_over(&self.gh.shared(), &repo, number, now).unwrap()
    }

    fn opens_outside_any_unit(&self, file: &str, content: &str) -> u64 {
        self.opens(&format!("chat/{file}"), file, content).0
    }

    fn the_one_comment_says(&self, words: &[&str]) {
        let comments = self.comments();
        assert_eq!(comments.len(), 1, "{comments:?}");
        for word in words {
            assert!(comments[0].contains(word), "{word}: {}", comments[0]);
        }
    }

    fn round(&self) -> StackRound {
        self.round_of(&mut self.lander())
    }

    fn gates(&self) -> usize {
        self.gated.borrow().len()
    }

    fn tip(&self) -> String {
        support::remote_head(&self.harness)
    }

    fn landed_as(&self, number: u64) -> Vec<String> {
        let landed = format!(" Merge pull request #{number} from wf/");
        support::git(
            &self.harness.origin,
            &["log", "--first-parent", "--format=%H %s", "main"],
        )
        .lines()
        .filter_map(|line| line.split_once(&landed))
        .map(|(commit, _)| commit.to_owned())
        .collect()
    }

    fn assert_merged(&self, number: u64) {
        if self.gh.pr_file(number, "state") != "MERGED" {
            assert_eq!(self.gh.state_of(number), "MERGED", "pull request {number}");
        }
        assert_eq!(
            self.landed_as(number),
            [self.gh.merge_commit(number)],
            "pull request {number}"
        );
    }

    fn assert_left(&self, number: u64) {
        assert_eq!(self.gh.state_of(number), "OPEN", "pull request {number}");
        assert!(self.landed_as(number).is_empty(), "pull request {number}");
    }

    fn failures_posted(&self) -> usize {
        self.gh
            .calls()
            .iter()
            .filter(|call| {
                call.starts_with("api repos/{owner}/{repo}/statuses/")
                    && call.contains(&format!("context={STACK_LANDER_STATUS}"))
            })
            .count()
    }

    fn said_to_be_checked(&self) -> Vec<(String, i64)> {
        let refs = support::git(
            &self.harness.origin,
            &["for-each-ref", "--format=%(refname)", BEING_CHECKED_REFS],
        );
        refs.lines()
            .map(|name| {
                let said = name.strip_prefix(&format!("{BEING_CHECKED_REFS}main/"));
                let (head, until) = said.unwrap().split_once('/').unwrap();
                (head.to_owned(), until.parse().unwrap())
            })
            .collect()
    }

    fn comments(&self) -> Vec<String> {
        std::fs::read_dir(self.gh.state.join("comments"))
            .into_iter()
            .flatten()
            .map(|comment| std::fs::read_to_string(comment.unwrap().path()).unwrap())
            .collect()
    }
}

#[test]
fn eight_finished_pull_requests_land_in_one_push_after_one_gate() {
    let stacks = Stacks::new();
    stacks.finishes_parts(8, None);
    let round = stacks.round();
    assert_eq!(stacks.gates(), 1);
    assert_eq!(round.landed.len(), 1, "{round:?}");
    assert_eq!(round.landed[0].pull_requests, (1..=8).collect::<Vec<_>>());
    assert_eq!(round.landed[0].commit, stacks.tip());
    assert_eq!(*stacks.gated.borrow(), [stacks.tip()]);
    for number in 1..=8 {
        stacks.assert_merged(number);
    }
    assert!(stacks.round().did_nothing());
    assert_eq!(stacks.gates(), 1);
}

const COMPANY: SignedDuration = SignedDuration::from_mins(10);

impl Stacks {
    fn lander_that_waits(&self) -> StackLander {
        self.lander().a_lone_change_waits(Some(COMPANY))
    }

    fn a_session_starts(&self, title: &str) -> (u64, String) {
        let root = &self.harness.root;
        let started = lane::WorkStart {
            starting: &lane::Starting {
                holder: Some(String::from("claude-session-a")),
                ..lane::Starting::of(Repo::new(root))
            },
            root,
            state_dir: &self.harness.state_dir,
            gh: &self.gh.shared(),
            on: lane::StartOn::Title(String::from(title)),
            in_a_new_tree: false,
        }
        .begin()
        .unwrap();
        assert!(started.branch.starts_with("wf/"), "{started:?}");
        (self.gh.on_branch(&started.branch)[0], started.branch)
    }

    fn round_beside_this_store(&self) -> StackRound {
        let mut store = self.harness.store();
        self.lander_that_waits()
            .round_in_company(
                &mut |gate: &ToGate<'_>| Ok::<_, lane::Error>(self.gate(gate)),
                &mut |alone| lane::company_may_come(&mut store, alone, self.harness.clock.now()),
            )
            .unwrap()
    }

    fn waits(&self, round: &StackRound) -> Option<u64> {
        let alone = round.waits_for_company.as_ref();
        let now = self.harness.clock.now();
        let kept = lane::waits_for_company(&self.harness.state_dir, now);
        assert_eq!(kept.as_ref(), alone, "status reads what the round said");
        if let Some(alone) = alone {
            assert_eq!(alone.until, alone.since + COMPANY);
        }
        alone.map(|alone| alone.pull_request)
    }
}

#[test]
fn a_lone_change_is_checked_with_the_next_that_finishes_or_once_it_waited_since_it_was_ready() {
    for company_comes in [true, false] {
        let stacks = Stacks::new();
        let first = stacks.finishes("first.txt");
        let ready = stacks.harness.clock.now();
        stacks.harness.clock.advance(COMPANY / 2);
        let mut lander = stacks.lander_that_waits();
        let round = stacks.round_of(&mut lander);
        assert_eq!(stacks.waits(&round), Some(first));
        assert_eq!(round.waits_for_company.unwrap().since, ready);
        assert_eq!(stacks.said_to_be_checked(), []);
        stacks
            .harness
            .clock
            .advance(COMPANY / 2 - SignedDuration::from_secs(1));
        assert_eq!(stacks.waits(&stacks.round_of(&mut lander)), Some(first));
        assert_eq!(stacks.gates(), 0);
        let mut lands = vec![first];
        if company_comes {
            lands.push(stacks.finishes("second.txt"));
        } else {
            stacks.harness.clock.advance(SignedDuration::from_secs(1));
        }
        let round = stacks.round_of(&mut lander);
        assert_eq!(landings(&round), [lands]);
        assert_eq!(stacks.waits(&round), None);
        assert_eq!(stacks.gates(), 1);
    }
}

#[test]
fn a_lone_change_waits_for_nothing_unless_told_to_and_when_no_company_may_come() {
    let stacks = Stacks::new();
    let first = stacks.finishes("first.txt");
    assert_eq!(landings(&stacks.round()), [[first]]);
    let second = stacks.finishes("second.txt");
    let asked = RefCell::new(Vec::new());
    let round = stacks
        .lander_that_waits()
        .round_in_company(
            &mut |gate: &ToGate<'_>| Ok::<_, lane::Error>(stacks.gate(gate)),
            &mut |alone| {
                asked.borrow_mut().push(alone.gate.pull_requests.to_vec());
                Ok(false)
            },
        )
        .unwrap();
    assert_eq!(landings(&round), [[second]]);
    assert_eq!(*asked.borrow(), [[second]]);
}

#[test]
fn a_draft_a_session_started_is_no_company_and_an_unfinished_change_of_a_lane_elsewhere_is() {
    let stacks = Stacks::new();
    stacks.a_session_starts("Take days over it");
    let first = stacks.finishes("first.txt");
    let round = stacks.round_beside_this_store();
    assert_eq!(stacks.waits(&round), None);
    assert_eq!(landings(&round), [[first]]);
    stacks.opens("wf/of-a-lane-elsewhere", "elsewhere.txt", "text");
    let second = stacks.finishes("second.txt");
    let round = stacks.round_beside_this_store();
    assert_eq!(stacks.waits(&round), Some(second));
}

#[test]
fn a_change_that_conflicts_with_the_first_is_no_company_and_is_waited_for_no_longer_than_any() {
    let stacks = Stacks::new();
    stacks.starts_a_list();
    let (first, head) = stacks.opens("wf/first", LIST, "first\nmine\n");
    let (second, _) = stacks.finishes_adding("theirs");
    stacks.harness.clock.advance(COMPANY / 2);
    stacks.gh.has_status(&head, GATE, "success");
    let mut lander = stacks.lander_that_waits();
    let round = stacks.round_of(&mut lander);
    assert_eq!(stacks.waits(&round), Some(first));
    assert!(round.conflicts.contains_key(&second), "{round:?}");
    stacks.harness.clock.advance(COMPANY / 2);
    let round = stacks.round_of(&mut lander);
    assert_eq!(landings(&round), [[first]], "the second is ready that long");
}

#[test]
fn a_change_judged_alone_after_its_group_failed_waits_for_no_company() {
    let stacks = Stacks::new();
    stacks.finishes_parts(2, Some(2));
    let round = stacks.round_of(&mut stacks.lander_that_waits());
    assert_eq!(landings(&round), [[1]]);
    assert_eq!(round.sent_back, [2]);
    assert_eq!(stacks.waits(&round), None);
}

#[test]
fn a_lander_that_ends_leaves_no_change_said_to_wait() {
    let stacks = Stacks::new();
    let one = stacks.finishes("one.txt");
    let mut lander = stacks.lander_that_waits();
    let round = stacks.round_of(&mut lander);
    assert_eq!(stacks.waits(&round), Some(one));
    lander.ends();
    let now = stacks.harness.clock.now();
    assert_eq!(
        lane::waits_for_company(&stacks.harness.state_dir, now),
        None
    );
}

fn landings(round: &StackRound) -> Vec<&[u64]> {
    let landed = round.landed.iter();
    landed
        .map(|landed| landed.pull_requests.as_slice())
        .collect()
}

#[test]
fn a_bad_first_pull_request_of_eight_goes_back_with_the_output_and_the_seven_land_in_seven_gates() {
    let stacks = Stacks::new();
    stacks.finishes_parts(8, Some(1));
    let mut lander = stacks.lander();
    let round = stacks.round_of(&mut lander);
    assert_eq!(stacks.gates(), 7, "the first place takes the most gates");
    assert_eq!(round.sent_back, [1]);
    assert_eq!(landings(&round), [[2, 3, 4, 5, 6, 7, 8]]);
    for number in 2..=8 {
        stacks.assert_merged(number);
    }
    stacks.assert_left(1);
    assert!(stacks.gated.borrow().contains(&stacks.tip()));
    let comments = stacks.comments();
    assert_eq!(comments.len(), 1);
    assert!(comments[0].contains(GATE_SAYS), "{}", comments[0]);
    assert!(comments[0].contains("exit code 101"), "{}", comments[0]);
    assert!(
        !comments[0].contains(&*stacks.harness.dir.path().to_string_lossy()),
        "a public comment names no path of this machine: {}",
        comments[0]
    );
    assert_eq!(stacks.failures_posted(), 1);
    assert!(stacks.round_of(&mut lander).did_nothing());
    assert!(stacks.round().did_nothing());
    assert_eq!((stacks.gates(), stacks.failures_posted()), (7, 1));
}

#[test]
fn one_bad_pull_request_at_any_later_place_of_four_goes_back_and_the_three_land_in_order() {
    let expected: [(u64, usize, [&[u64]; 2]); 3] = [
        (2, 5, [&[1], &[3, 4]]),
        (3, 5, [&[1, 2], &[4]]),
        (4, 4, [&[1, 2], &[3]]),
    ];
    for (bad, gates, landed) in expected {
        let stacks = Stacks::new();
        stacks.finishes_parts(4, Some(bad));
        let round = stacks.round();
        assert_eq!(round.sent_back, [bad]);
        assert_eq!(landings(&round), landed, "{bad} is bad");
        assert_eq!(stacks.gates(), gates, "{bad} is bad");
        for number in (1..=4).filter(|number| *number != bad) {
            stacks.assert_merged(number);
        }
        stacks.assert_left(bad);
        assert!(stacks.gated.borrow().contains(&stacks.tip()));
    }
}

#[test]
fn of_two_that_pass_alone_and_fail_together_the_first_lands_and_the_second_goes_back() {
    let stacks = Stacks::new();
    stacks
        .fails
        .set(|tree| tree.join("one.txt").exists() && tree.join("two.txt").exists());
    stacks.finishes("one.txt");
    stacks.finishes("two.txt");
    let round = stacks.round();
    assert_eq!(round.sent_back, [2], "{round:?}");
    stacks.assert_merged(1);
    stacks.assert_left(2);
    assert!(stacks.comments()[0].contains(GATE_SAYS));
}

#[test]
fn a_branch_that_moves_while_the_gate_runs_is_not_pushed_until_a_gated_commit_holds_the_move() {
    let stacks = Stacks::new();
    stacks.finishes("one.txt");
    stacks.finishes("two.txt");
    let mut lander = stacks.lander();
    let round = lander
        .round(&mut |asked: &ToGate<'_>| {
            support::push_elsewhere(&stacks.harness.origin, "moved.txt", "text");
            Ok::<_, lane::Error>(stacks.gate(asked))
        })
        .unwrap();
    let moved = stacks.tip();
    assert!(round.started_over && round.look_again_now(), "{round:?}");
    assert!(round.landed.is_empty(), "{round:?}");
    stacks.assert_left(1);
    stacks.assert_left(2);
    stacks.round_of(&mut lander);
    stacks.assert_merged(1);
    stacks.assert_merged(2);
    assert_eq!(stacks.gated.borrow().last(), Some(&stacks.tip()));
    support::git(
        &stacks.harness.origin,
        &["merge-base", "--is-ancestor", &moved, "main"],
    );
}

#[test]
fn a_commit_taken_off_the_branch_while_the_gate_runs_is_not_put_back() {
    let stacks = Stacks::new();
    let kept = stacks.tip();
    support::push_elsewhere(&stacks.harness.origin, "dropped.txt", "text");
    let dropped = stacks.tip();
    stacks.finishes("one.txt");
    stacks.finishes("two.txt");
    let mut lander = stacks.lander();
    let round = lander
        .round(&mut |asked: &ToGate<'_>| {
            assert!(asked.tree.join("dropped.txt").exists());
            support::git(
                &stacks.harness.origin,
                &["update-ref", "refs/heads/main", &kept, &dropped],
            );
            Ok::<_, lane::Error>(stacks.gate(asked))
        })
        .unwrap();
    assert_eq!(stacks.tip(), kept, "{round:?}");
    assert!(round.started_over && round.look_again_now(), "{round:?}");
    assert!(round.landed.is_empty(), "{round:?}");
    stacks.assert_left(1);
    stacks.assert_left(2);
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.landed[0].pull_requests, [1, 2], "{round:?}");
    stacks.assert_merged(1);
    stacks.assert_merged(2);
    assert_eq!(stacks.gated.borrow().last(), Some(&stacks.tip()));
    let landed = support::git(&stacks.harness.origin, &["rev-list", "main"]);
    assert!(landed.contains(&kept) && !landed.contains(&dropped));
}

impl Stacks {
    fn round_of_three_while(&self, happens: impl Fn(&Stacks)) -> (StackRound, support::Capture) {
        self.finishes_parts(3, None);
        support::push_elsewhere(&self.harness.origin, "landed-before.txt", "text");
        support::git(&self.writer, &["fetch", "-q", "origin"]);
        let mut lander = self.lander();
        captured(|| {
            lander
                .round(&mut |asked: &ToGate<'_>| {
                    if self.gates() == 0 {
                        happens(self);
                    }
                    Ok::<_, lane::Error>(self.gate(asked))
                })
                .unwrap()
        })
    }

    fn pushes_what_was_committed_on(&self, branch: &str, commits: impl Fn(&Path)) -> String {
        let from = format!("origin/{branch}");
        support::git(&self.writer, &["checkout", "-q", "-B", branch, &from]);
        commits(&self.writer);
        support::git(&self.writer, &["push", "-q", "origin", branch]);
        support::git(&self.writer, &["rev-parse", "HEAD"])
    }

    fn files_of(&self, commit: &str) -> String {
        let files = format!("{commit}^{{tree}}");
        support::git(&self.harness.origin, &["rev-parse", &files])
    }

    fn main_holds(&self, commit: &str) -> bool {
        let landed = support::git(&self.harness.origin, &["rev-list", "main"]);
        landed.contains(commit)
    }

    fn turns_into_a_draft(&self, number: u64) {
        std::fs::write(self.gh.pr(number).join("draft"), "").unwrap();
    }
}

const SECOND: &str = "wf/part-2.txt";

#[test]
fn a_head_that_only_merged_the_branch_during_the_check_lands_with_the_round_as_merged() {
    let stacks = Stacks::new();
    let (round, capture) = stacks.round_of_three_while(|stacks| {
        stacks.pushes_what_was_committed_on(SECOND, |writer| {
            support::git(writer, &["merge", "-q", "--no-edit", "origin/main"]);
        });
    });
    assert_eq!(landings(&round), [[1, 2, 3]], "{round:?}");
    assert!(!round.started_over, "{round:?}");
    assert_eq!(stacks.gates(), 1);
    assert_eq!(round.landed[0].commit, stacks.tip());
    let checked = stacks.gated.borrow()[0].clone();
    assert!(stacks.main_holds(&checked));
    assert_eq!(stacks.files_of("main"), stacks.files_of(&checked));
    for number in 1..=3 {
        assert_eq!(stacks.gh.state_of(number), "MERGED", "{number}");
    }
    assert!(capture.named("stack_lander.started_over").is_empty());
    let moved = capture.named("stack_lander.moved_during_its_check");
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert_eq!(moved[0]["pull_request"], "2");
    assert_eq!(moved[0]["lands_too"], "true");
}

#[test]
fn a_head_with_a_new_change_on_top_lands_as_it_was_checked_and_the_new_change_lands_later() {
    let stacks = Stacks::new();
    let (round, _) = stacks.round_of_three_while(|stacks| {
        stacks.pushes(SECOND, &format!("origin/{SECOND}"), "more.txt", "text");
    });
    assert_eq!(landings(&round), [[1, 2, 3]], "{round:?}");
    assert!(!round.started_over, "{round:?}");
    assert_eq!(*stacks.gated.borrow(), [stacks.tip()]);
    stacks.assert_merged(1);
    stacks.assert_merged(3);
    assert_eq!(stacks.gh.state_of(2), "OPEN");
    assert_eq!(stacks.landed_file("part-2.txt"), "text");
    let files = support::git(&stacks.harness.origin, &["ls-tree", "--name-only", "main"]);
    assert!(!files.contains("more.txt"), "{files}");
    assert!(stacks.round().did_nothing(), "the new head is not finished");
    stacks.gh.has_status(&stacks.gh.head_of(2), GATE, "success");
    assert_eq!(landings(&stacks.round()), [[2]]);
    assert_eq!(stacks.gh.state_of(2), "MERGED");
    assert_eq!(stacks.landed_file("more.txt"), "text");
}

const QUEUED: &str = "";

fn ran_as(conclusions: &[&str]) -> String {
    let runs: Vec<String> = conclusions
        .iter()
        .enumerate()
        .map(|(hour, conclusion)| {
            let (status, started) = match *conclusion {
                QUEUED => ("QUEUED", String::from("0001-01-01T00:00:00Z")),
                _ => ("COMPLETED", format!("2026-01-02T0{hour}:04:05Z")),
            };
            format!(
                r#"{{"__typename":"CheckRun","name":"test","workflowName":"ci","status":"{status}","conclusion":"{conclusion}","startedAt":"{started}"}}"#
            )
        })
        .collect();
    format!("[{}]", runs.join(","))
}

#[test]
fn a_run_cancelled_on_the_checked_head_because_a_new_one_was_pushed_withdraws_nothing() {
    let stacks = Stacks::new();
    let (round, _) = stacks.round_of_three_while(|stacks| {
        stacks.gh.checks_on_head(2, &ran_as(&["CANCELLED"]));
        stacks.pushes(SECOND, &format!("origin/{SECOND}"), "more.txt", "text");
    });
    assert_eq!(landings(&round), [[1, 2, 3]], "{round:?}");
    assert!(!round.started_over, "{round:?}");
}

#[test]
fn one_withdrawn_during_the_check_is_named_and_only_the_changes_below_it_are_the_next_stack() {
    type Withdraws = fn(&Stacks);
    let withdrawn: [(&str, Withdraws); 13] = [
        ("was rewritten", |stacks| {
            let from = support::git(&stacks.writer, &["rev-parse", "origin/main"]);
            let origin = &stacks.harness.origin;
            support::commits_straight_to(origin, SECOND, &from, "part-2.txt", "other");
        }),
        ("turned into a draft", |stacks| stacks.turns_into_a_draft(2)),
        ("turned into a draft", |stacks| {
            stacks.pushes(SECOND, &format!("origin/{SECOND}"), "more.txt", "text");
            stacks.turns_into_a_draft(2);
        }),
        ("a review asks for changes to", |stacks| {
            let head = stacks.gh.head_of(2);
            let review = format!(
                r#"[{{"id":"PRR_1","author":{{"login":"reviewer"}},"body":"wait","state":"CHANGES_REQUESTED","commit":{{"oid":"{head}"}}}}]"#
            );
            stacks.gh.written("PRR_1", r#""author":{"login":"reviewer","__typename":"User"},"editor":null,"lastEditedAt":null"#);
            std::fs::write(stacks.gh.pr(2).join("reviews"), review).unwrap();
        }),
        ("waits for an approving review now", |stacks| {
            stacks.gh.decides_on_reviews(2, "REVIEW_REQUIRED");
        }),
        ("was closed", |stacks| {
            stacks.gh.run(&["pr", "close", "2"]);
        }),
        ("ci/other failed on", |stacks| {
            let head = stacks.gh.head_of(2);
            stacks.gh.has_status(&head, "ci/other", "failure");
        }),
        ("test waits until a person approves its run on", |stacks| {
            stacks.gh.checks_on_head(2, &ran_as(&["ACTION_REQUIRED"]));
        }),
        ("the latest run of test was cancelled on", |stacks| {
            stacks.gh.checks_on_head(2, &ran_as(&["CANCELLED"]));
        }),
        ("the latest run of test was cancelled on", |stacks| {
            let runs = ran_as(&["FAILURE", "CANCELLED"]);
            stacks.gh.checks_on_head(2, &runs);
        }),
        ("the latest run of test was cancelled on", |stacks| {
            let runs = ran_as(&["FAILURE", "CANCELLED"]);
            stacks.gh.checks_on_head(2, &runs);
            stacks.pushes(SECOND, &format!("origin/{SECOND}"), "more.txt", "text");
        }),
        ("test runs again on", |stacks| {
            stacks.gh.checks_on_head(2, &ran_as(&["FAILURE", QUEUED]));
        }),
        ("ci/other failed on", |stacks| {
            let head = stacks.gh.head_of(2);
            stacks.gh.has_status(&head, "ci/other", "failure");
            let new = stacks.pushes(SECOND, &format!("origin/{SECOND}"), "more.txt", "text");
            stacks.gh.has_status(&new, GATE, "success");
        }),
    ];
    for (why, withdraws) in withdrawn {
        let stacks = Stacks::new();
        let (round, capture) = stacks.round_of_three_while(withdraws);
        assert_eq!(landings(&round), [[1]], "{why}: {round:?}");
        assert!(round.started_over && round.look_again_now(), "{round:?}");
        assert_eq!(stacks.gates(), 2, "{why}");
        assert_eq!(stacks.gated.borrow().last(), Some(&stacks.tip()), "{why}");
        stacks.assert_merged(1);
        stacks.assert_left(3);
        assert!(stacks.landed_as(2).is_empty(), "{why}");
        let named = capture.named("stack_lander.started_over");
        assert_eq!(named.len(), 1, "{named:?}");
        assert_eq!(named[0]["pull_request"], "2", "{named:?}");
        assert!(named[0]["why"].contains(why), "{why}: {named:?}");
        let next = stacks.round();
        assert_eq!(landings(&next)[0].last(), Some(&3), "{why}: {next:?}");
    }
}

#[test]
fn nothing_lands_when_the_first_of_the_stack_was_withdrawn_and_the_rest_are_the_next_round() {
    let stacks = Stacks::new();
    let before = Cell::new(None);
    let (round, capture) = stacks.round_of_three_while(|stacks| {
        before.set(Some(stacks.tip()));
        stacks.turns_into_a_draft(1);
    });
    assert!(round.landed.is_empty(), "{round:?}");
    assert!(round.started_over && round.look_again_now(), "{round:?}");
    assert_eq!((stacks.gates(), Some(stacks.tip())), (1, before.take()));
    let named = capture.named("stack_lander.started_over");
    assert_eq!(named[0]["pull_request"], "1", "{named:?}");
    assert_eq!(landings(&stacks.round()), [[2, 3]]);
}

#[test]
fn a_branch_that_moved_starts_the_round_over_even_when_a_pull_request_in_it_moved_too() {
    let stacks = Stacks::new();
    let (round, capture) = stacks.round_of_three_while(|stacks| {
        stacks.turns_into_a_draft(2);
        support::push_elsewhere(&stacks.harness.origin, "moved.txt", "text");
    });
    assert!(round.landed.is_empty(), "{round:?}");
    assert!(round.started_over, "{round:?}");
    assert_eq!(stacks.gates(), 1);
    let named = capture.named("stack_lander.started_over");
    assert_eq!(named.len(), 1, "{named:?}");
    assert!(!named[0].contains_key("pull_request"), "{named:?}");
    assert_eq!(named[0]["why"], "main moved");
}

#[test]
fn a_new_head_that_holds_a_dropped_commit_is_not_landed_with_the_round_though_no_file_differs() {
    let stacks = Stacks::new();
    let dropped = stacks.pushes("main", "origin/main", "dropped.txt", "a bad landing");
    support::moves_the_branch_back(&stacks.harness.origin);
    support::git(&stacks.writer, &["fetch", "-q", "origin"]);
    std::fs::write(stacks.gh.state.join("moved_back_from"), &dropped).unwrap();
    let (round, capture) = stacks.round_of_three_while(|stacks| {
        stacks.pushes_what_was_committed_on(SECOND, |writer| {
            support::git(writer, &["merge", "-q", "--no-edit", &dropped]);
            support::git(writer, &["revert", "--no-edit", "-m", "1", "HEAD"]);
        });
    });
    assert_eq!(landings(&round), [[1, 2, 3]], "{round:?}");
    assert_eq!(*stacks.gated.borrow(), [stacks.tip()]);
    assert!(!stacks.main_holds(&dropped));
    assert_eq!(stacks.gh.state_of(2), "OPEN");
    let moved = capture.named("stack_lander.moved_during_its_check");
    assert_eq!(moved[0]["changes_no_file"], "true", "{moved:?}");
    assert_eq!(moved[0]["brings_back"], "true", "{moved:?}");
}

#[test]
fn a_finished_change_lands_behind_five_hundred_newer_pull_requests_in_five_calls() {
    let stacks = Stacks::new();
    let finished = stacks.finishes("first.txt");
    for other in 1..=500 {
        stacks.gh.opened(&format!("other/{other}"), "unrelated");
    }
    let fork = stacks.finishes("fork.txt");
    std::fs::write(stacks.gh.pr(fork).join("fork"), "").unwrap();
    let draft = stacks.finishes("draft.txt");
    stacks.turns_into_a_draft(draft);
    let calls_before = stacks.gh.calls().len();
    assert_eq!(landings(&stacks.round()), [[finished]]);
    let calls = stacks.gh.calls();
    let reads = &calls[calls_before..];
    assert!(
        reads.len() <= 5,
        "ask GitHub only for matching heads and their details: {reads:?}"
    );
    assert!(
        reads.iter().any(|call| call.contains("head:wf/")
            && call.contains("isDraft")
            && call.contains("headRefOid")
            && !call.contains("reviews")
            && !call.contains("statusCheckRollup")),
        "{reads:?}"
    );
    for call in reads
        .iter()
        .filter(|call| call.contains("pullRequest(number:"))
    {
        assert_eq!(call.matches("pullRequest(number:").count(), 1, "{call}");
        assert!(call.contains("pullRequest(number:1)"), "{call}");
    }
    stacks.assert_merged(finished);
    stacks.assert_left(fork);
    stacks.assert_left(draft);
}

impl Stacks {
    fn unfinished(&self, count: u64) {
        let (_, head) = self.opens("wf/unfinished-1", "unfinished.txt", "waiting");
        std::fs::create_dir_all(self.harness.origin.join("refs/heads/wf")).unwrap();
        for i in 2..=count {
            let branch = format!("wf/unfinished-{i}");
            let reference = self.harness.origin.join("refs/heads").join(&branch);
            std::fs::write(reference, format!("{head}\n")).unwrap();
            self.gh.opened(&branch, "waiting");
        }
    }
}

#[test]
fn all_one_hundred_and_fifty_heads_are_judged_in_batches_and_only_the_stack_is_read_before_pushing()
{
    let stacks = Stacks::new();
    stacks.unfinished(149);
    let finished = stacks.finishes("last.txt");
    let mut unfinished = Vec::new();
    let round = stacks
        .lander_that_waits()
        .round_in_company(
            &mut |gate| Ok::<_, lane::Error>(stacks.gate(gate)),
            &mut |alone| {
                unfinished.extend(alone.unfinished_branches.iter().cloned());
                Ok(false)
            },
        )
        .unwrap();
    let mut expected: Vec<_> = (1..=149).map(|i| format!("wf/unfinished-{i}")).collect();
    expected.sort();
    assert_eq!(unfinished, expected);
    assert_eq!(landings(&round), [[finished]]);
    let calls = stacks.gh.calls();
    let batches: Vec<_> = calls
        .iter()
        .filter(|call| call.contains("pullRequest(number:"))
        .collect();
    assert!(
        batches.len() <= 9,
        "read the details in batches, got {} calls",
        batches.len()
    );
    let last = batches.last().unwrap();
    assert_eq!(last.matches("pullRequest(number:").count(), 1, "{last}");
    assert!(last.contains("pullRequest(number:150)"), "{last}");
}

#[test]
fn the_search_continues_past_githubs_thousand_results_without_skipping_tied_creation_times() {
    let stacks = Stacks::new();
    for n in 1..=1000 {
        if n == 1000 {
            stacks
                .gh
                .now(stacks.harness.clock.now() + SignedDuration::from_secs(1));
        }
        let fork = stacks.gh.opened(&format!("wf/fork-{n}"), "from a fork");
        std::fs::write(stacks.gh.pr(fork).join("fork"), "").unwrap();
    }
    let last = stacks.finishes("last.txt");
    assert_eq!(landings(&stacks.round()), [[last]]);
    assert!(
        stacks
            .gh
            .calls()
            .iter()
            .any(|call| call.contains("created:>="))
    );
}

#[test]
fn a_failed_second_page_ends_the_round_before_any_check_or_push() {
    let stacks = Stacks::new();
    stacks.finishes("first.txt");
    stacks.unfinished(100);
    let before = stacks.tip();
    std::fs::write(
        stacks.gh.state.join("refuse-next-page"),
        "second page unavailable",
    )
    .unwrap();
    let why = stacks
        .lander()
        .round(&mut |gate| Ok::<_, lane::Error>(stacks.gate(gate)))
        .unwrap_err()
        .to_string();
    assert!(why.contains("second page unavailable"), "{why}");
    assert_eq!(stacks.gates(), 0);
    assert_eq!(stacks.tip(), before);
}

#[test]
fn a_stale_search_head_neither_supplies_a_pass_nor_hides_the_current_heads_pass() {
    let stacks = Stacks::new();
    let ready = stacks.finishes("ready.txt");
    let (waiting, head) = stacks.opens("wf/waiting", "waiting.txt", "waiting");
    let passed = stacks.gh.head_of(ready);
    std::fs::write(stacks.gh.pr(ready).join("indexed-head"), head).unwrap();
    std::fs::write(stacks.gh.pr(waiting).join("indexed-head"), passed).unwrap();
    assert_eq!(landings(&stacks.round()), [[ready]]);
    stacks.assert_merged(ready);
    stacks.assert_left(waiting);
}

#[test]
fn a_failure_on_the_next_page_of_checks_holds_a_landing() {
    let stacks = Stacks::new();
    let ready = stacks.finishes("ready.txt");
    let mut checks = vec![
        serde_json::json!({"__typename":"StatusContext","context":"ci","state":"SUCCESS"});
        100
    ];
    checks[0]["context"] = serde_json::json!(GATE);
    checks
        .push(serde_json::json!({"__typename":"StatusContext","context":"slow","state":"FAILURE"}));
    stacks
        .gh
        .checks_on_head(ready, &serde_json::to_string(&checks).unwrap());
    assert!(stacks.round().did_nothing());
    stacks.assert_left(ready);
}

#[test]
fn only_a_finished_pull_request_of_the_factory_lands() {
    let stacks = Stacks::new();
    let before = stacks.tip();
    let draft = stacks.finishes("draft.txt");
    std::fs::write(stacks.gh.pr(draft).join("draft"), "").unwrap();
    let fork = stacks.finishes("fork.txt");
    std::fs::write(stacks.gh.pr(fork).join("fork"), "").unwrap();
    let (_, ungated) = stacks.opens("wf/ungated", "ungated.txt", "text");
    stacks.gh.has_status(&ungated, "gate/other", "success");
    let (_, pending) = stacks.opens("wf/pending", "pending.txt", "text");
    stacks.gh.has_status(&pending, GATE, "pending");
    let (_, failed) = stacks.opens("wf/failed", "failed.txt", "text");
    stacks.gh.has_status(&failed, GATE, "failure");
    let (_, red) = stacks.opens("wf/red", "red.txt", "text");
    stacks.gh.has_status(&red, GATE, "success");
    stacks.gh.has_status(&red, "gate/other", "failure");
    stacks.gh.has_status(&red, "gate/slow", "pending");
    stacks.finishes("pushed-since.txt");
    support::git(&stacks.writer, &["fetch", "-q", "origin"]);
    stacks.pushes(
        "wf/pushed-since.txt",
        "origin/wf/pushed-since.txt",
        "since.txt",
        "text",
    );
    let (_, outside) = stacks.opens("someones/wf/branch", "outside.txt", "text");
    stacks.gh.has_status(&outside, GATE, "success");
    assert!(stacks.round().did_nothing());
    assert_eq!(stacks.gates(), 0);
    assert_eq!(stacks.tip(), before);
    let finished = stacks.finishes("finished.txt");
    let round = stacks.round();
    assert_eq!(round.landed[0].pull_requests, [finished]);
    for number in 1..finished {
        stacks.assert_left(number);
    }
}

#[test]
fn one_whose_required_review_is_missing_is_in_no_stack_until_github_calls_it_approved() {
    let stacks = Stacks::new();
    stacks.finishes_parts(3, None);
    stacks.gh.decides_on_reviews(1, "APPROVED");
    stacks.gh.decides_on_reviews(2, "REVIEW_REQUIRED");
    stacks.gh.reviewed_by(2, "passer-by", "APPROVED");
    assert_eq!(landings(&stacks.round()), [[1, 3]]);
    assert!(stacks.round().did_nothing());
    assert_eq!(stacks.gates(), 1);
    stacks.gh.decides_on_reviews(2, "CHANGES_REQUESTED");
    assert!(stacks.round().did_nothing());
    stacks.gh.decides_on_reviews(2, "APPROVED");
    assert_eq!(landings(&stacks.round()), [[2]]);
}

#[test]
fn one_that_conflicts_with_those_under_it_is_left_out_and_the_rest_land() {
    let stacks = Stacks::new();
    stacks.finishes_with("same.txt", "one");
    let (second, head) = stacks.opens("wf/second", "same.txt", "two");
    stacks.gh.has_status(&head, GATE, "success");
    stacks.finishes("third.txt");
    let round = stacks.round();
    assert_eq!(round.landed[0].pull_requests, [1, 3]);
    assert_eq!(round.conflicts[&2], ["same.txt"]);
    assert!(round.sent_back.is_empty());
    stacks.assert_left(second);
}

fn puts_the_base_branchs_line_first(tree: &Path, files: &[String]) -> Result<(), String> {
    for file in files {
        let lines_of = |stage: u8| support::git(tree, &["show", &format!(":{stage}:{file}")]);
        let [ancestor, pull_request, base] = [1, 2, 3].map(lines_of);
        let added = pull_request.strip_prefix(&ancestor).unwrap().trim();
        std::fs::write(tree.join(file), format!("{base}\n{added}\n")).unwrap();
        support::git(tree, &["add", "--", file]);
    }
    Ok(())
}

fn stages_the_markers(tree: &Path, files: &[String]) -> Result<(), String> {
    for file in files {
        support::git(tree, &["add", "--", file]);
    }
    Ok(())
}

fn aborts_the_merge(tree: &Path, _: &[String]) -> Result<(), String> {
    support::git(tree, &["merge", "--abort"]);
    Ok(())
}

fn gives_up(tree: &Path, files: &[String]) -> Result<(), String> {
    stages_the_markers(tree, files)?;
    Err(String::from("cannot settle it"))
}

#[test]
fn the_operator_signs_both_a_clean_stack_merge_and_one_a_resolver_settled() {
    let stacks = Stacks::new();
    stacks.starts_a_list();
    for line in ["one", "two"] {
        stacks.finishes_adding(line);
    }
    let root = &stacks.harness.root;
    let mut repo = Repo::new(root);
    repo.commits = signing::configured(root);
    let mut lander = StackLander::new(stacks.gh.shared(), repo, &stacks.harness.state_dir, GATE)
        .home(Some(stacks.harness.dir.path().to_owned()))
        .resolve_with(vec![
            Resolver::new("list", [LIST], puts_the_base_branchs_line_first).unwrap(),
        ]);
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.landed[0].pull_requests, [1, 2], "{round:?}");
    let tip = stacks.tip();
    signing::verified(root, &tip, "configured");
    signing::verified(root, &format!("{tip}^"), "configured");
}

#[test]
fn two_that_each_add_a_line_to_one_list_land_in_one_stack_with_the_base_branchs_line_first() {
    let stacks = Stacks::new();
    stacks.starts_a_list();
    let base = stacks.tip();
    let added = ["zebra", "apple"].map(|line| stacks.finishes_adding(line));
    let mut lander = stacks.lander_with(puts_the_base_branchs_line_first);
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.landed.len(), 1, "{round:?}");
    assert_eq!(round.landed[0].pull_requests, [1, 2]);
    assert!(round.conflicts.is_empty(), "{round:?}");
    assert_eq!(*stacks.gated.borrow(), [stacks.tip()]);
    assert_eq!(stacks.landed_file(LIST), "first\nzebra\napple");
    for (number, head) in &added {
        stacks.assert_merged(*number);
        assert_eq!(
            &stacks.gh.head_of(*number),
            head,
            "the lander pushes to no pull request's branch"
        );
    }
    let of_main = |commit: &str| support::git(&stacks.harness.origin, &["rev-parse", commit]);
    assert_eq!(of_main("main^2"), added[1].1);
    assert_eq!(of_main("main^1^2"), added[0].1);
    assert_eq!(of_main("main^1^1"), base);
}

fn keeps_it_deleted(tree: &Path, files: &[String]) -> Result<(), String> {
    for file in files {
        support::git(tree, &["rm", "-q", "-f", "--", file]);
    }
    Ok(())
}

#[test]
fn one_that_changed_a_file_another_in_its_stack_deletes_lands_without_it_when_a_resolver_deletes_it()
 {
    let stacks = Stacks::new();
    stacks.starts_a_list();
    let (deletes, head) = stacks.opens_deleting("wf/deletes", LIST);
    stacks.gh.has_status(&head, GATE, "success");
    let (changes, _) = stacks.finishes_adding("zebra");
    let round = stacks.round_of(&mut stacks.lander_with(keeps_it_deleted));
    assert!(round.conflicts.is_empty(), "{round:?}");
    assert_eq!(
        round.landed[0].pull_requests,
        [deletes, changes],
        "{round:?}"
    );
    stacks.assert_merged(changes);
    let files = support::git(&stacks.harness.origin, &["ls-tree", "--name-only", "main"]);
    assert!(!files.lines().any(|file| file == LIST), "{files}");
}

#[test]
fn one_whose_conflict_no_resolver_settles_whole_is_left_out_and_the_rest_land() {
    for resolve in [stages_the_markers, aborts_the_merge, gives_up] {
        let stacks = Stacks::new();
        stacks.starts_a_list();
        stacks.finishes_adding("zebra");
        stacks.finishes_adding("apple");
        stacks.finishes("third.txt");
        let round = stacks.round_of(&mut stacks.lander_with(resolve));
        assert_eq!(round.landed[0].pull_requests, [1, 3], "{round:?}");
        assert_eq!(round.conflicts[&2], [LIST]);
        assert_eq!(stacks.landed_file(LIST), "first\nzebra");
        assert_eq!(stacks.gates(), 1);
        stacks.assert_left(2);
    }
}

#[test]
fn one_with_a_conflicted_file_no_resolver_names_is_left_out_and_the_rest_land() {
    let stacks = Stacks::new();
    stacks.starts_a_list();
    for (branch, line) in [("wf/one", "zebra"), ("wf/two", "apple")] {
        stacks.pushes(branch, "origin/main", "same.txt", line);
        let head = stacks.pushes(branch, branch, LIST, &format!("first\n{line}\n"));
        stacks.gh.opened(branch, line);
        stacks.gh.has_status(&head, GATE, "success");
    }
    stacks.finishes("third.txt");
    let round = stacks.round_of(&mut stacks.lander_with(puts_the_base_branchs_line_first));
    assert_eq!(round.landed[0].pull_requests, [1, 3], "{round:?}");
    assert_eq!(round.conflicts[&2], [LIST, "same.txt"]);
    assert_eq!(stacks.landed_file(LIST), "first\nzebra");
    stacks.assert_left(2);
}

const LISTING: &str = "listing.txt";
const CANNOT_READ: &str = "cannot read a part";
const LISTS_THE_PARTS: &str = "if grep -q broken part-*.txt; then echo 'cannot read a part' >&2; exit 3; fi; cat part-*.txt > listing.txt; echo stray > stray.txt";

impl Stacks {
    fn starts_a_listing(&self) {
        support::push_elsewhere(&self.harness.origin, "part-m.txt", "m\n");
        support::push_elsewhere(&self.harness.origin, LISTING, "m\n");
        support::git(&self.writer, &["fetch", "-q", "origin"]);
    }

    fn finishes_files(&self, from: &str, name: &str, files: &[(&str, &str)]) -> u64 {
        let branch = format!("wf/{name}");
        let mut head = support::git(&self.writer, &["rev-parse", from]);
        for (file, content) in files {
            head = self.pushes(&branch, &head, file, content);
        }
        let number = self.gh.opened(&branch, name);
        self.gh.has_status(&head, GATE, "success");
        number
    }

    fn finishes_a_listed_part(&self, name: &str, content: &str) -> u64 {
        let part = format!("part-{name}.txt");
        let listing = format!("{name}\nm\n");
        self.finishes_files(
            "origin/main",
            name,
            &[(part.as_str(), content), (LISTING, listing.as_str())],
        )
    }

    fn lander_that_lists_with(&self, program: &str, script: &str) -> StackLander {
        let listing = Resolver::writes_again("listing", LISTING, program, ["-c", script]);
        self.lander().resolve_with(vec![listing])
    }

    fn round_that_lists_the_parts(&self) -> StackRound {
        self.round_of(&mut self.lander_that_lists_with("sh", LISTS_THE_PARTS))
    }

    fn assert_its_lane_was_told(&self, number: u64) {
        self.assert_left(number);
        assert_eq!(self.failures_posted(), 1);
        let comments = self.comments();
        assert_eq!(comments.len(), 1, "{comments:?}");
        assert!(comments[0].contains(GATE_SAYS), "{}", comments[0]);
    }
}

fn holds_a_broken_part(tree: &Path) -> bool {
    ["part-a.txt", "part-b.txt"]
        .iter()
        .any(|part| std::fs::read_to_string(tree.join(part)).is_ok_and(|text| text == "broken\n"))
}

#[test]
fn two_whose_lines_are_neighbours_in_a_written_file_land_in_one_stack_with_both_lines() {
    let stacks = Stacks::new();
    stacks.starts_a_listing();
    stacks.finishes_a_listed_part("a", "a\n");
    stacks.finishes_a_listed_part("b", "b\n");
    let round = stacks.round_that_lists_the_parts();
    assert_eq!(landings(&round), [[1, 2]], "{round:?}");
    assert_eq!(stacks.landed_file(LISTING), "a\nb\nm");
    assert_eq!(stacks.gates(), 1);
}

#[test]
fn a_merge_without_a_conflict_writes_the_stale_file_again_in_the_merge_commit_and_no_other_file() {
    let stacks = Stacks::new();
    let before_the_listing = support::git(&stacks.writer, &["rev-parse", "origin/main"]);
    stacks.starts_a_listing();
    let base = stacks.tip();
    let number = stacks.finishes_files(&before_the_listing, "a", &[("part-a.txt", "a\n")]);
    let head = stacks.gh.head_of(number);
    let round = stacks.round_that_lists_the_parts();
    assert_eq!(landings(&round), [[number]], "{round:?}");
    assert_eq!(stacks.landed_file(LISTING), "a\nm");
    stacks.assert_merged(number);
    let git = |args: &[&str]| support::git(&stacks.harness.origin, args);
    assert_eq!(
        git(&["rev-parse", "main^1", "main^2"]),
        format!("{base}\n{head}")
    );
    assert_eq!(
        git(&["diff", "--name-only", "main^1", "main"]),
        "listing.txt\npart-a.txt"
    );
}

#[test]
fn a_written_file_is_left_alone_while_a_file_it_is_written_from_is_unmerged() {
    let stacks = Stacks::new();
    stacks.starts_a_listing();
    for (name, line) in [("one", "a\n"), ("two", "b\n")] {
        let listing = format!("{line}m\n");
        let files = [("part-a.txt", line), (LISTING, listing.as_str())];
        stacks.finishes_files("origin/main", name, &files);
    }
    let round = stacks.round_that_lists_the_parts();
    assert_eq!(landings(&round), [[1]], "{round:?}");
    assert_eq!(round.conflicts[&2], [LISTING, "part-a.txt"]);
    assert!(round.not_written_again.is_empty(), "{round:?}");
    stacks.assert_left(2);
}

#[test]
fn one_whose_file_cannot_be_written_again_is_left_out_with_the_reason_and_the_rest_land() {
    for conflicts in [true, false] {
        let stacks = Stacks::new();
        stacks.starts_a_listing();
        stacks.finishes_a_listed_part("a", "a\n");
        if conflicts {
            stacks.finishes_a_listed_part("b", "broken\n");
        } else {
            stacks.finishes_files("origin/main", "b", &[("part-b.txt", "broken\n")]);
        }
        stacks.finishes_files("origin/main", "c", &[("part-c.txt", "c\n")]);
        stacks.fails.set(holds_a_broken_part);
        let mut lander = stacks.lander_that_lists_with("sh", LISTS_THE_PARTS);
        let round = stacks.round_of(&mut lander);
        assert_eq!(landings(&round), [[1, 3]], "{round:?}");
        let why = &round.not_written_again[&2];
        assert!(why.contains(CANNOT_READ) && why.contains("exit 3"), "{why}");
        assert!(why.contains(LISTING), "{why}");
        assert!(round.conflicts.is_empty(), "{round:?}");
        assert_eq!(stacks.landed_file(LISTING), "a\nc\nm");
        stacks.assert_left(2);
        assert!(round.sent_back.is_empty(), "{round:?}");
        assert!(round.look_again_now(), "{round:?}");
        let round = stacks.round_of(&mut lander);
        if conflicts {
            assert!(
                round.did_nothing(),
                "GitHub tells its lane of the conflict: {round:?}"
            );
            assert_eq!(stacks.failures_posted(), 0);
        } else {
            assert_eq!(round.sent_back, [2], "{round:?}");
            assert!(round.not_written_again.is_empty(), "{round:?}");
            stacks.assert_its_lane_was_told(2);
            assert!(stacks.round_of(&mut lander).did_nothing());
        }
    }
}

#[test]
fn one_whose_file_cannot_be_written_on_the_branch_is_gated_alone_after_the_rest_of_its_round_landed()
 {
    let stacks = Stacks::new();
    stacks.starts_a_listing();
    stacks.fails.set(holds_a_broken_part);
    stacks.finishes_files("origin/main", "a", &[("part-a.txt", "broken\n")]);
    stacks.finishes_files("origin/main", "c", &[("part-c.txt", "c\n")]);
    let round = stacks.round_that_lists_the_parts();
    assert_eq!(landings(&round), [[2]], "{round:?}");
    assert_eq!(round.sent_back, [1], "{round:?}");
    assert_eq!(stacks.landed_file(LISTING), "c\nm");
    stacks.assert_its_lane_was_told(1);
}

#[test]
fn a_command_that_gave_no_answer_is_not_blamed_on_the_pull_request() {
    for (program, script) in [("no-such-program", ""), ("sh", "kill -9 $$")] {
        let stacks = Stacks::new();
        stacks.starts_a_listing();
        stacks.finishes_files("origin/main", "a", &[("part-a.txt", "a\n")]);
        let mut lander = stacks.lander_that_lists_with(program, script);
        for _ in 0..2 {
            let round = stacks.round_of(&mut lander);
            assert!(round.not_written_again[&1].contains(program), "{round:?}");
            assert!(round.sent_back.is_empty(), "{round:?}");
        }
        assert_eq!((stacks.gates(), stacks.failures_posted()), (0, 0));
        stacks.assert_left(1);
        let round = stacks.round_that_lists_the_parts();
        assert_eq!(landings(&round), [[1]], "{round:?}");
    }
}

const NOTES: &str = "notes";

fn two_notes_share_a_number(tree: &Path) -> bool {
    let mut numbers: Vec<String> = std::fs::read_dir(tree.join(NOTES))
        .unwrap()
        .map(|note| note.unwrap().file_name().to_string_lossy()[..4].to_owned())
        .collect();
    numbers.sort();
    numbers.windows(2).any(|pair| pair[0] == pair[1])
}

impl Stacks {
    fn with_a_note() -> Stacks {
        let stacks = Stacks::new();
        stacks.fails.set(two_notes_share_a_number);
        support::git(&stacks.writer, &["checkout", "-q", "main"]);
        std::fs::create_dir(stacks.writer.join(NOTES)).unwrap();
        stacks.pushes("main", "origin/main", "notes/0001-first.txt", "first");
        stacks
    }

    fn finishes_notes(&self, name: &str, notes: &[&str]) -> u64 {
        let paths: Vec<String> = notes.iter().map(|note| format!("{NOTES}/{note}")).collect();
        let files: Vec<(&str, &str)> = paths.iter().map(|path| (path.as_str(), name)).collect();
        self.finishes_files("origin/main", name, &files)
    }

    fn lander_that_numbers(&self) -> StackLander {
        self.lander()
            .resolve_with(vec![Resolver::numbers("notes", NOTES)])
    }

    fn landed_notes(&self) -> Vec<(String, String)> {
        let inside = format!("{NOTES}/");
        let listed = ["ls-tree", "--name-only", "main", &inside];
        support::git(&self.harness.origin, &listed)
            .lines()
            .map(|path| {
                let name = path.trim_start_matches(&inside).to_owned();
                (name, self.landed_file(path))
            })
            .collect()
    }

    fn assert_landed_notes(&self, notes: &[(&str, &str)]) {
        let expected: Vec<(String, String)> = notes
            .iter()
            .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
            .collect();
        assert_eq!(self.landed_notes(), expected);
    }
}

#[test]
fn two_that_add_a_file_of_one_number_land_in_one_stack_and_the_later_gets_the_next_free_number() {
    for (of_a, of_b, landed) in [
        ("0002-a.txt", "0002-b.txt", ["0002-a.txt", "0003-b.txt"]),
        ("0002-b.txt", "0002-a.txt", ["0002-b.txt", "0003-a.txt"]),
        ("0002-c.txt", "0002-c.txt", ["0002-c.txt", "0003-c.txt"]),
    ] {
        let stacks = Stacks::with_a_note();
        stacks.finishes_notes("a", &[of_a]);
        let later = stacks.finishes_notes("b", &[of_b]);
        let head = stacks.gh.head_of(later);
        let round = stacks.round_of(&mut stacks.lander_that_numbers());
        assert_eq!(landings(&round), [[1, 2]], "{round:?}");
        stacks.assert_landed_notes(&[
            ("0001-first.txt", "first"),
            (landed[0], "a"),
            (landed[1], "b"),
        ]);
        assert_eq!(stacks.gates(), 1);
        assert_eq!(
            support::git(&stacks.harness.origin, &["rev-parse", "main^2"]),
            head,
            "the new number is part of the merge commit"
        );
    }
}

#[test]
fn one_that_adds_a_file_of_a_number_that_landed_in_an_earlier_round_lands_with_the_next_free_one() {
    let stacks = Stacks::with_a_note();
    let later = stacks.finishes_notes("b", &["0002-b.txt", "0003-more.txt"]);
    let head = stacks.gh.head_of(later);
    stacks.gh.has_status(&head, GATE, "pending");
    stacks.finishes_notes("a", &["0002-a.txt"]);
    let mut lander = stacks.lander_that_numbers();
    assert_eq!(landings(&stacks.round_of(&mut lander)), [[2]]);
    stacks.gh.has_status(&head, GATE, "success");
    let round = stacks.round_of(&mut lander);
    assert_eq!(landings(&round), [[later]], "{round:?}");
    stacks.assert_landed_notes(&[
        ("0001-first.txt", "first"),
        ("0002-a.txt", "a"),
        ("0003-b.txt", "b"),
        ("0004-more.txt", "b"),
    ]);
}

#[test]
fn a_file_the_branch_has_that_two_changed_keeps_its_number_and_the_later_change_is_left_out() {
    let stacks = Stacks::with_a_note();
    stacks.finishes_notes("a", &["0001-first.txt"]);
    let later = stacks.finishes_notes("b", &["0001-first.txt", "0002-b.txt"]);
    let round = stacks.round_of(&mut stacks.lander_that_numbers());
    assert_eq!(landings(&round), [[1]], "{round:?}");
    assert_eq!(round.conflicts[&later], ["notes/0001-first.txt"]);
    stacks.assert_landed_notes(&[("0001-first.txt", "a")]);
    stacks.assert_left(later);
}

#[test]
fn one_settled_onto_what_an_earlier_stack_of_the_round_landed_lands_though_github_says_it_conflicts()
 {
    let stacks = Stacks::new();
    stacks.starts_a_list();
    stacks.finishes_adding("zebra");
    stacks.finishes(BAD);
    stacks.finishes_adding("apple");
    let round = stacks.round_of(&mut stacks.lander_with(puts_the_base_branchs_line_first));
    assert!(!round.started_over, "{round:?}");
    assert_eq!(round.sent_back, [2], "{round:?}");
    stacks.assert_merged(1);
    stacks.assert_merged(3);
    assert_eq!(stacks.landed_file(LIST), "first\nzebra\napple");
}

#[test]
fn a_branch_that_fails_the_gate_by_itself_sends_nothing_back_and_takes_what_mends_it() {
    let stacks = Stacks::new();
    stacks.fails.set(|tree| !tree.join("mends.txt").exists());
    stacks.finishes("one.txt");
    stacks.finishes("two.txt");
    let mut lander = stacks.lander();
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.fail_with_the_branch, [1, 2], "{round:?}");
    assert!(round.sent_back.is_empty() && !round.look_again_now());
    assert!(stacks.comments().is_empty());
    assert_eq!(stacks.gates(), 4, "one round gates the branch once");
    stacks.round_of(&mut lander);
    assert_eq!(
        stacks.gates(),
        7,
        "the next round gates the branch and each lone failure once more"
    );
    stacks.round_of(&mut lander);
    assert_eq!(
        stacks.gates(),
        8,
        "a later round gates only the branch again"
    );
    assert_eq!(stacks.gated.borrow().last(), Some(&stacks.tip()));
    stacks.finishes("mends.txt");
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.landed[0].pull_requests, [1, 2, 3], "{round:?}");
}

#[test]
fn one_that_flakes_alone_lands_when_its_gate_passes_the_second_time() {
    let stacks = Stacks::new();
    stacks.flaky_gates.set(&[1]);
    stacks.finishes("one.txt");
    let round = stacks.round();
    assert_eq!(round.landed[0].pull_requests, [1], "{round:?}");
    assert!(round.sent_back.is_empty(), "{round:?}");
    assert_eq!(stacks.failures_posted(), 0);
    assert_eq!(stacks.gates(), 3);
    stacks.assert_merged(1);
}

#[test]
fn one_that_mends_the_branch_and_flakes_once_lands_in_the_next_round() {
    let stacks = Stacks::new();
    stacks.fails.set(|tree| !tree.join("mends.txt").exists());
    stacks.flaky_gates.set(&[1]);
    stacks.finishes("mends.txt");
    let mut lander = stacks.lander();
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.fail_with_the_branch, [1], "{round:?}");
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.landed.len(), 1, "{round:?}");
    assert_eq!(stacks.failures_posted(), 0);
    assert_eq!(stacks.gates(), 3);
    stacks.assert_merged(1);
}

#[test]
fn a_flake_of_the_branch_alone_shields_a_bad_one_for_one_round() {
    let stacks = Stacks::new();
    stacks.flaky_gates.set(&[2]);
    stacks.finishes(BAD);
    let mut lander = stacks.lander();
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.fail_with_the_branch, [1], "{round:?}");
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.sent_back, [1], "{round:?}");
    assert_eq!(stacks.gates(), 4, "twice for it and twice for the branch");
}

#[test]
fn a_flake_of_the_branch_alone_stops_no_landing_in_the_next_round() {
    let stacks = Stacks::new();
    stacks.flaky_gates.set(&[1, 2]);
    stacks.finishes("one.txt");
    let mut lander = stacks.lander();
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.fail_with_the_branch, [1], "{round:?}");
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.landed[0].pull_requests, [1], "{round:?}");
    assert_eq!(stacks.failures_posted(), 0);
    stacks.assert_merged(1);
}

#[test]
fn one_that_fails_on_a_broken_branch_mended_before_its_own_check_starts_over_and_is_not_sent_back()
{
    let stacks = Stacks::new();
    stacks.fails.set(|tree| !tree.join("mends.txt").exists());
    let one = stacks.finishes("one.txt");
    let mut lander = stacks.lander();
    let round = lander
        .round(&mut |asked: &ToGate<'_>| {
            let gated = stacks.gate(asked);
            if stacks.gates() == 1 {
                assert_eq!(asked.pull_requests, [one]);
                assert!(matches!(gated, Gated::Failed { .. }), "{gated:?}");
                support::push_elsewhere(&stacks.harness.origin, "mends.txt", "by hand");
            }
            Ok::<_, lane::Error>(gated)
        })
        .unwrap();
    let started_over = StackRound {
        started_over: true,
        ..StackRound::default()
    };
    assert_eq!(round, started_over);
    assert_eq!((stacks.gates(), stacks.failures_posted()), (1, 0));
    assert!(stacks.comments().is_empty());
    stacks.assert_left(one);
    let round = stacks.round_of(&mut lander);
    assert_eq!(landings(&round), [[one]], "{round:?}");
    stacks.assert_merged(one);
}

#[test]
fn one_whose_second_gate_is_stopped_is_judged_in_the_next_round() {
    let stacks = Stacks::new();
    stacks.finishes(BAD);
    let mut lander = stacks.lander();
    let round = lander
        .round(&mut |asked: &ToGate<'_>| {
            let gated = stacks.gate(asked);
            Ok::<_, lane::Error>(if stacks.gates() == 3 {
                Gated::Stopped {
                    why: String::from("interrupted"),
                }
            } else {
                gated
            })
        })
        .unwrap();
    assert_eq!(round.no_verdict.as_deref(), Some("interrupted"));
    assert_eq!(stacks.failures_posted(), 0);
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.sent_back, [1], "{round:?}");
    assert_eq!(stacks.gates(), 4);
}

#[test]
fn a_gate_without_a_verdict_lands_nothing_and_sends_nothing_back() {
    let stacks = Stacks::new();
    stacks.finishes("one.txt");
    let before = stacks.tip();
    let round = stacks
        .lander()
        .round(&mut |_: &ToGate<'_>| {
            Ok::<_, lane::Error>(Gated::NoVerdict {
                why: String::from("killed for memory"),
            })
        })
        .unwrap();
    assert_eq!(round.no_verdict.as_deref(), Some("killed for memory"));
    assert!(round.without_a_verdict.is_empty(), "{round:?}");
    assert!(!round.look_again_now());
    assert_eq!(stacks.tip(), before);
    assert_eq!(stacks.failures_posted(), 0);
}

#[test]
fn what_failed_on_a_broken_branch_is_not_sent_back_when_another_mends_it_in_the_same_round() {
    let stacks = Stacks::new();
    stacks
        .fails
        .set(|tree| !tree.join("mends.txt").exists() || holds_bad(tree));
    stacks.finishes("one.txt");
    stacks.finishes("two.txt");
    stacks.finishes("mends.txt");
    stacks.finishes(BAD);
    let mut lander = stacks.lander();
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.sent_back, [4], "{round:?}");
    assert_eq!(round.fail_with_the_branch, [1, 2], "{round:?}");
    assert_eq!(stacks.failures_posted(), 1);
    stacks.assert_merged(3);
    assert!(round.look_again_now());
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.landed[0].pull_requests, [1, 2], "{round:?}");
    stacks.assert_left(4);
}

#[test]
fn a_move_that_leaves_the_stacks_files_the_same_is_gated_again_before_the_push() {
    let stacks = Stacks::new();
    stacks.finishes("one.txt");
    let mut lander = stacks.lander();
    let round = lander
        .round(&mut |asked: &ToGate<'_>| {
            stacks.moves_main_without_changing_a_file();
            Ok::<_, lane::Error>(stacks.gate(asked))
        })
        .unwrap();
    assert!(round.started_over, "{round:?}");
    stacks.round_of(&mut lander);
    stacks.assert_merged(1);
    assert_eq!(stacks.gates(), 2);
    assert_eq!(stacks.gated.borrow().last(), Some(&stacks.tip()));
}

#[test]
fn one_the_gate_gives_no_verdict_on_is_set_apart_and_the_rest_land() {
    for heavy in [1, 4] {
        let stacks = Stacks::new();
        stacks.finishes_parts(4, Some(heavy));
        let gate = |asked: &ToGate<'_>| {
            Ok::<_, lane::Error>(match stacks.gate(asked) {
                Gated::Failed { .. } => Gated::NoVerdict {
                    why: String::from("killed for memory"),
                },
                other => other,
            })
        };
        let mut lander = stacks.lander();
        let round = lander.round(&mut { gate }).unwrap();
        assert!(round.landed.is_empty(), "{round:?}");
        assert_eq!(stacks.gates(), 1, "the stack stays whole");
        let round = lander.round(&mut { gate }).unwrap();
        assert_eq!(round.without_a_verdict[&heavy], "killed for memory");
        assert_eq!(round.no_verdict, None);
        for number in (1..=4).filter(|number| *number != heavy) {
            stacks.assert_merged(number);
        }
        stacks.assert_left(heavy);
        assert_eq!(stacks.failures_posted(), 0);
        let round = lander.round(&mut { gate }).unwrap();
        assert_eq!(
            round.without_a_verdict.contains_key(&heavy),
            heavy == 1,
            "it is tried again once the branch holds what landed after it: {round:?}"
        );
        let gates = stacks.gates();
        assert!(lander.round(&mut { gate }).unwrap().did_nothing());
        assert_eq!(stacks.gates(), gates, "it is not gated again as it was");
        stacks.finishes("five.txt");
        let round = lander.round(&mut { gate }).unwrap();
        assert_eq!(round.landed[0].pull_requests, [5], "{round:?}");
        assert_eq!(stacks.gates(), gates + 1);
    }
}

fn no_verdict() -> Gated {
    Gated::NoVerdict {
        why: String::from("killed for memory"),
    }
}

impl Stacks {
    fn round_without_a_verdict_when(
        &self,
        lander: &mut StackLander,
        silent: impl Fn(&ToGate<'_>) -> bool,
    ) -> StackRound {
        lander
            .round(&mut |asked: &ToGate<'_>| {
                let gated = self.gate(asked);
                Ok::<_, lane::Error>(if silent(asked) { no_verdict() } else { gated })
            })
            .unwrap()
    }
}

#[test]
fn a_stack_whose_check_gives_no_verdict_once_is_checked_again_whole_and_lands_in_one_push() {
    let stacks = Stacks::new();
    for number in 1..=4 {
        assert_eq!(stacks.finishes(&format!("part-{number}.txt")), number);
    }
    let mut lander = stacks.lander();
    let round = stacks.round_without_a_verdict_when(&mut lander, |_| true);
    assert_eq!(round.no_verdict.as_deref(), Some("killed for memory"));
    assert!(
        round.landed.is_empty() && !round.look_again_now(),
        "{round:?}"
    );
    assert_eq!(stacks.gates(), 1, "no half is checked");
    assert_eq!(stacks.finishes("part-5.txt"), 5);
    let round = stacks.round_of(&mut lander);
    assert_eq!(stacks.gates(), 2);
    assert_eq!(round.landed.len(), 1, "{round:?}");
    assert_eq!(round.landed[0].pull_requests, [1, 2, 3, 4, 5]);
}

#[test]
fn a_check_that_never_gives_a_verdict_waits_longer_each_time_and_lands_the_whole_stack_once_it_does()
 {
    let stacks = Stacks::new();
    let clock = Rc::new(Cell::new(jiff::Timestamp::UNIX_EPOCH));
    let read = Rc::clone(&clock);
    let mut lander = stacks.lander().reads_clock_with(move || read.get());
    stacks.finishes("first.txt");
    stacks.round_of(&mut lander);
    stacks.assert_merged(1);
    for file in ["two.txt", "three.txt", "four.txt"] {
        stacks.finishes(file);
    }
    let mut waited = Vec::new();
    let mut gates = Vec::new();
    for _ in 0..4 {
        let before = stacks.gates();
        let round = stacks.round_without_a_verdict_when(&mut lander, |_| true);
        assert_eq!(round.no_verdict.as_deref(), Some("killed for memory"));
        assert!(round.without_a_verdict.is_empty(), "{round:?}");
        gates.push(stacks.gates() - before);
        let until = lander.waits_until();
        waited.push(until.map(|until| until.duration_since(clock.get()).as_mins()));
        clock.set(until.unwrap_or(clock.get()));
    }
    assert_eq!(
        gates,
        [1, 2, 1, 1],
        "the branch passed before, and is checked all the same"
    );
    assert_eq!(waited, [None, Some(10), Some(20), Some(40)]);
    let shown = lane::stack_check(&stacks.harness.state_dir);
    assert_eq!(
        shown.cannot_run().unwrap().since,
        jiff::Timestamp::UNIX_EPOCH
    );
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.landed[0].pull_requests, [2, 3, 4], "{round:?}");
    assert_eq!(lander.waits_until(), None);
    let shown = lane::stack_check(&stacks.harness.state_dir);
    assert_eq!(shown.cannot_run(), None);
}

#[test]
fn a_lander_started_anew_for_each_round_still_finds_the_one_that_gets_no_verdict() {
    let stacks = Stacks::new();
    stacks.finishes_parts(4, Some(2));
    let heavy = |asked: &ToGate<'_>| holds_bad(asked.tree);
    let round = stacks.round_without_a_verdict_when(&mut stacks.lander(), heavy);
    assert!(round.landed.is_empty(), "{round:?}");
    let round = stacks.round_without_a_verdict_when(&mut stacks.lander(), heavy);
    assert_eq!(round.without_a_verdict[&2], "killed for memory");
    for number in [1, 3, 4] {
        stacks.assert_merged(number);
    }
    stacks.assert_left(2);
}

#[test]
fn what_is_left_without_a_verdict_waits_though_others_of_the_round_landed() {
    let stacks = Stacks::new();
    stacks.finishes_parts(4, Some(2));
    let mut lander = stacks.lander();
    let left = [3, 4];
    let round =
        stacks.round_without_a_verdict_when(&mut lander, |asked| asked.pull_requests == left);
    assert_eq!(round.landed.len(), 1, "{round:?}");
    assert_eq!(round.landed[0].pull_requests, [1]);
    assert_eq!(round.sent_back, [2]);
    assert_eq!(round.no_verdict.as_deref(), Some("killed for memory"));
    assert!(!round.look_again_now(), "{round:?}");
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.landed[0].pull_requests, left, "{round:?}");
}

#[test]
fn one_alone_without_a_verdict_is_set_apart_only_while_the_branch_gets_one() {
    let stacks = Stacks::new();
    stacks.finishes("first.txt");
    let mut lander = stacks.lander();
    stacks.round_of(&mut lander);
    stacks.finishes(BAD);
    let round = stacks.round_without_a_verdict_when(&mut lander, |_| true);
    assert!(round.without_a_verdict.is_empty(), "{round:?}");
    assert!(round.no_verdict.is_some(), "{round:?}");
    let heavy = |asked: &ToGate<'_>| holds_bad(asked.tree);
    let round = stacks.round_without_a_verdict_when(&mut lander, heavy);
    assert_eq!(round.without_a_verdict[&2], "killed for memory");
    assert_eq!(round.no_verdict, None);
    stacks.finishes("third.txt");
    let round = stacks.round_without_a_verdict_when(&mut lander, heavy);
    assert_eq!(round.landed[0].pull_requests, [3], "{round:?}");
}

const MENDS: &str = "mends.txt";
const HEAVY: &str = "heavy.txt";

#[test]
fn one_that_mends_a_broken_branch_lands_beside_one_that_fails_and_one_without_a_verdict() {
    let stacks = Stacks::new();
    let fails = |tree: &Path| !tree.join(MENDS).exists() || holds_bad(tree);
    stacks.fails.set(fails);
    for file in [BAD, MENDS, HEAVY] {
        stacks.finishes(file);
    }
    let heavy = |asked: &ToGate<'_>| !fails(asked.tree) && asked.tree.join(HEAVY).exists();
    let mut lander = stacks.lander();
    let round = stacks.round_without_a_verdict_when(&mut lander, heavy);
    assert_eq!(round.fail_with_the_branch, [1], "{round:?}");
    assert_eq!(round.landed.len(), 1, "{round:?}");
    assert_eq!(round.landed[0].pull_requests, [2]);
    assert_eq!(round.without_a_verdict[&3], "killed for memory");
    stacks.assert_merged(2);
    let round = stacks.round_without_a_verdict_when(&mut lander, heavy);
    assert_eq!(round.sent_back, [1], "{round:?}");
    stacks.assert_left(3);
}

#[test]
fn only_a_check_of_the_branch_in_this_round_splits_what_first_gets_no_verdict_after_a_failure() {
    for passed_in_an_earlier_round in [false, true] {
        let stacks = Stacks::new();
        let mut lander = stacks.lander();
        if passed_in_an_earlier_round {
            stacks.finishes("first.txt");
            stacks.round_of(&mut lander);
        }
        let [bad, light, heavy] = [BAD, "light.txt", HEAVY].map(|file| stacks.finishes(file));
        let round = stacks.round_without_a_verdict_when(&mut lander, |asked| {
            !holds_bad(asked.tree) && asked.tree.join(HEAVY).exists()
        });
        assert_eq!(round.sent_back, [bad], "{round:?}");
        if passed_in_an_earlier_round {
            assert_eq!(round.no_verdict.as_deref(), Some("killed for memory"));
            stacks.assert_left(light);
        } else {
            assert_eq!(round.without_a_verdict[&heavy], "killed for memory");
            stacks.assert_merged(light);
        }
        stacks.assert_left(heavy);
    }
}

impl Stacks {
    fn quick_lander(&self) -> StackLander {
        self.lander().quick_check_first(true)
    }

    fn finishes_as_number(&self, at: u64, file: &str, count: u64) {
        for number in 1..=count {
            let part = format!("part-{number}.txt");
            let file = if number == at { file } else { &part };
            assert_eq!(self.finishes(file), number);
        }
    }

    fn quick_checks(&self) -> usize {
        self.checked_quickly.borrow().len()
    }

    fn assert_sent_back_once_by_the_quick_check(&self) {
        let comments = self.comments();
        assert_eq!(comments.len(), 1, "{comments:?}");
        assert!(comments[0].contains(QUICK_CHECK_SAYS), "{}", comments[0]);
        assert_eq!(self.failures_posted(), 1);
    }
}

#[test]
fn nine_land_in_one_push_after_one_full_check_when_one_of_ten_fails_the_quick_check() {
    let stacks = Stacks::new();
    stacks.finishes_as_number(4, DOES_NOT_COMPILE, 10);
    let mut lander = stacks.quick_lander();
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.landed.len(), 1, "{round:?}");
    assert_eq!(round.landed[0].pull_requests, [1, 2, 3, 5, 6, 7, 8, 9, 10]);
    assert_eq!(round.sent_back, [4]);
    assert_eq!(*stacks.gated.borrow(), [stacks.tip()]);
    let checked = stacks.checked_quickly.borrow().clone();
    assert!(checked.len() <= 11, "{checked:?}");
    stacks.assert_left(4);
    stacks.assert_sent_back_once_by_the_quick_check();
    assert!(stacks.round_of(&mut lander).did_nothing());
}

#[test]
fn the_first_and_the_last_of_a_stack_go_back_when_each_fails_the_quick_check_alone() {
    let stacks = Stacks::new();
    stacks
        .fails_quickly
        .set(|tree| tree.join("first.txt").exists() || tree.join("last.txt").exists());
    for file in ["first.txt", "between.txt", "last.txt"] {
        stacks.finishes(file);
    }
    let round = stacks.round_of(&mut stacks.quick_lander());
    assert_eq!(round.landed.len(), 1, "{round:?}");
    assert_eq!(round.landed[0].pull_requests, [2]);
    assert_eq!(round.sent_back, [1, 3]);
    assert_eq!(stacks.gates(), 1);
}

#[test]
fn a_stack_that_passes_the_quick_check_is_checked_quickly_once_and_fully_once() {
    let stacks = Stacks::new();
    stacks.finishes_parts(8, None);
    let round = stacks.round_of(&mut stacks.quick_lander());
    assert_eq!(round.landed.len(), 1, "{round:?}");
    assert_eq!((stacks.quick_checks(), stacks.gates()), (1, 1));
}

#[test]
fn a_full_check_is_told_of_a_quick_pass_only_on_the_very_files_it_checks() {
    for (quick_first, breaks) in [(true, false), (true, true), (false, false)] {
        let stacks = Stacks::new();
        let broken = if breaks { DOES_NOT_COMPILE } else { "two.txt" };
        for file in ["one.txt", broken, "three.txt"] {
            stacks.finishes(file);
        }
        let passed_quickly = RefCell::new(Vec::new());
        let round = stacks
            .lander()
            .quick_check_first(quick_first)
            .round(&mut |asked: &ToGate<'_>| {
                let known = passed_quickly.borrow().contains(&asked.files.to_owned());
                assert_eq!(asked.passed_quickly, known, "{:?}", asked.check);
                let gated = stacks.gate(asked);
                match asked.check {
                    StackGate::Quick if matches!(gated, Gated::Passed { .. }) => {
                        passed_quickly.borrow_mut().push(asked.files.to_owned());
                    }
                    StackGate::Quick | StackGate::NamedTests => {}
                    StackGate::Full => assert_eq!(asked.passed_quickly, quick_first),
                }
                Ok::<_, lane::Error>(gated)
            })
            .unwrap();
        assert_eq!(round.landed.len(), 1, "{round:?}");
    }
}

#[test]
fn of_two_that_fail_the_quick_check_only_together_the_first_lands_and_the_second_goes_back() {
    let stacks = Stacks::new();
    stacks
        .fails_quickly
        .set(|tree| tree.join("one.txt").exists() && tree.join("two.txt").exists());
    for file in ["one.txt", "between.txt", "two.txt"] {
        stacks.finishes(file);
    }
    let round = stacks.round_of(&mut stacks.quick_lander());
    assert_eq!(round.sent_back, [3], "{round:?}");
    assert_eq!(round.landed.len(), 1, "{round:?}");
    assert_eq!(round.landed[0].pull_requests, [1, 2]);
    assert_eq!(stacks.gates(), 1);
    stacks.assert_sent_back_once_by_the_quick_check();
}

#[test]
fn one_that_fails_the_quick_check_alone_goes_back_before_any_full_check_and_is_sorted_once() {
    let stacks = Stacks::new();
    let files = ["one.txt", BAD, "three.txt", DOES_NOT_COMPILE, "five.txt"];
    let [one, bad, three, broken, five] = files.map(|file| stacks.finishes(file));
    let sent_back_before_a_full_check = RefCell::new(Vec::new());
    let (round, capture) = captured(|| {
        stacks
            .quick_lander()
            .round(&mut |asked: &ToGate<'_>| {
                if asked.check == StackGate::Full {
                    let sent_back = stacks.failures_posted();
                    sent_back_before_a_full_check.borrow_mut().push(sent_back);
                    assert!(!asked.pull_requests.contains(&broken));
                }
                Ok::<_, lane::Error>(stacks.gate(asked))
            })
            .unwrap()
    });
    assert_eq!(sent_back_before_a_full_check.borrow()[0], 1);
    assert_eq!(round.sent_back, [broken, bad], "{round:?}");
    let sorted = capture.named("stack_lander.sorted_by_the_quick_check");
    assert_eq!(sorted.len(), 1, "{sorted:?}");
    for number in [one, three, five] {
        stacks.assert_merged(number);
    }
}

impl Stacks {
    fn sends_back(&self, number: u64) {
        let head = self.gh.head_of(number);
        self.gh.has_status(&head, STACK_LANDER_STATUS, "failure");
    }

    fn quick_round_while(
        &self,
        happens_at: impl Fn(&ToGate<'_>) -> bool,
        happens: impl Fn(&Stacks),
    ) -> (StackRound, Vec<(StackGate, Vec<u64>)>, support::Capture) {
        let mut checked = Vec::new();
        let mut lander = self.quick_lander();
        let (round, capture) = captured(|| {
            lander
                .round(&mut |asked: &ToGate<'_>| {
                    checked.push((asked.check, asked.pull_requests.to_vec()));
                    let gated = self.gate(asked);
                    if happens_at(asked) {
                        happens(self);
                    }
                    Ok::<_, lane::Error>(gated)
                })
                .unwrap()
        });
        (round, checked, capture)
    }

    fn refuses_to_list(&self) {
        self.gh.hook_before("api-graphql", "exit 1");
    }
}

fn both_in_the_quick_check(asked: &ToGate<'_>) -> bool {
    asked.check == StackGate::Quick && asked.pull_requests == [1, 2]
}

#[test]
fn one_that_left_during_the_quick_check_is_not_in_the_full_check_and_the_other_lands() {
    type Leaves = fn(&Stacks);
    let leaves: [(&str, Leaves); 3] = [
        ("sent back", |stacks| stacks.sends_back(1)),
        ("closed", |stacks| {
            stacks.gh.run(&["pr", "close", "1"]);
        }),
        ("another head", |stacks| {
            let branch = "wf/part-1.txt";
            let new = stacks.pushes(branch, &format!("origin/{branch}"), "more.txt", "text");
            stacks.gh.has_status(&new, GATE, "success");
        }),
    ];
    for (why, leaves) in leaves {
        let stacks = Stacks::new();
        stacks.finishes_parts(2, None);
        support::git(&stacks.writer, &["fetch", "-q", "origin"]);
        let (round, checked, capture) = stacks.quick_round_while(both_in_the_quick_check, leaves);
        assert_eq!(
            checked,
            [
                (StackGate::Quick, vec![1, 2]),
                (StackGate::Quick, vec![2]),
                (StackGate::Full, vec![2]),
            ],
            "{why}"
        );
        assert_eq!(landings(&round), [[2]], "{why}: {round:?}");
        assert!(stacks.landed_as(1).is_empty(), "{why}");
        assert_eq!(stacks.failures_posted(), 0, "{why}");
        let left = capture.named("stack_lander.left_during_the_round");
        assert_eq!(left.len(), 1, "{why}: {left:?}");
        assert_eq!(left[0]["pull_request"], "1");
        assert!(left[0]["why"].contains(why), "{why}: {left:?}");
    }
}

#[test]
fn one_sent_back_during_a_check_that_fails_is_neither_sorted_nor_checked_again() {
    let stacks = Stacks::new();
    stacks.finishes_as_number(1, DOES_NOT_COMPILE, 4);
    let first = |asked: &ToGate<'_>| asked.pull_requests == [1, 2, 3, 4];
    let (round, checked, _) = stacks.quick_round_while(first, |stacks| stacks.sends_back(1));
    assert_eq!(
        checked,
        [
            (StackGate::Quick, vec![1, 2, 3, 4]),
            (StackGate::Quick, vec![2, 3, 4]),
            (StackGate::Full, vec![2, 3, 4]),
        ]
    );
    assert_eq!(landings(&round), [[2, 3, 4]], "{round:?}");
    assert!(round.sent_back.is_empty(), "{round:?}");
    assert!(stacks.comments().is_empty());
}

#[test]
fn one_alone_sent_back_while_it_fails_is_not_checked_again_nor_told_twice() {
    let stacks = Stacks::new();
    stacks.finishes(BAD);
    let full = |asked: &ToGate<'_>| asked.check == StackGate::Full;
    let (round, checked, _) = stacks.quick_round_while(full, |stacks| stacks.sends_back(1));
    assert_eq!(
        checked,
        [(StackGate::Quick, vec![1]), (StackGate::Full, vec![1])]
    );
    assert!(round.did_nothing(), "{round:?}");
    assert!(stacks.comments().is_empty());
}

#[test]
fn a_list_github_does_not_give_before_the_full_check_leaves_the_stack_as_it_was() {
    let stacks = Stacks::new();
    stacks.finishes_parts(2, None);
    let (checked, capture) = captured(|| {
        let mut checked = Vec::new();
        let stopped = stacks
            .quick_lander()
            .round(&mut |asked: &ToGate<'_>| {
                checked.push((asked.check, asked.pull_requests.to_vec()));
                if asked.check == StackGate::Full {
                    return Ok(Gated::Stopped {
                        why: String::from("told to stop"),
                    });
                }
                stacks.sends_back(1);
                stacks.refuses_to_list();
                Ok::<_, lane::Error>(stacks.gate(asked))
            })
            .unwrap();
        assert_eq!(stopped.no_verdict.as_deref(), Some("told to stop"));
        checked
    });
    assert_eq!(
        checked,
        [
            (StackGate::Quick, vec![1, 2]),
            (StackGate::Full, vec![1, 2])
        ]
    );
    assert_eq!(capture.named("stack_lander.list_not_read_again").len(), 1);
}

fn holds_one_and_four(tree: &Path) -> bool {
    tree.join("one.txt").exists() && tree.join("four.txt").exists()
}

#[test]
fn one_that_fails_the_quick_check_only_beside_another_waits_until_that_one_landed() {
    let stacks = Stacks::new();
    stacks.fails_quickly.set(holds_one_and_four);
    let files = ["one.txt", BAD, "three.txt", "four.txt"];
    let [one, bad, three, four] = files.map(|file| stacks.finishes(file));
    let (round, capture) = captured(|| stacks.round_of(&mut stacks.quick_lander()));
    assert_eq!(round.sent_back, [bad, four], "{round:?}");
    stacks.assert_merged(one);
    stacks.assert_merged(three);
    let sorted = capture.named("stack_lander.sorted_by_the_quick_check");
    assert_eq!(sorted.len(), 1, "{sorted:?}");
}

#[test]
fn one_that_fails_the_quick_check_only_beside_one_that_goes_back_lands() {
    let stacks = Stacks::new();
    stacks
        .fails_quickly
        .set(|tree| holds_bad(tree) && tree.join("four.txt").exists());
    let files = ["one.txt", BAD, "three.txt", "four.txt"];
    let [one, bad, three, four] = files.map(|file| stacks.finishes(file));
    let round = stacks.round_of(&mut stacks.quick_lander());
    assert_eq!(round.sent_back, [bad], "{round:?}");
    for number in [one, three, four] {
        stacks.assert_merged(number);
    }
}

#[test]
fn one_left_out_while_the_branch_moves_is_judged_alone_first_in_the_next_round() {
    let stacks = Stacks::new();
    let files = ["one.txt", "two.txt", DOES_NOT_COMPILE];
    let [one, two, broken] = files.map(|file| stacks.finishes(file));
    stacks.the_toolchain_is("1.0");
    let mut lander = stacks.lander_that_reads_the_toolchain();
    let moved = Cell::new(false);
    let round = lander
        .round(&mut |asked: &ToGate<'_>| {
            let gated = stacks.gate(asked);
            if asked.pull_requests == [broken] && !moved.replace(true) {
                support::push_elsewhere(&stacks.harness.origin, "pushed.txt", "by hand");
            }
            Ok::<_, lane::Error>(gated)
        })
        .unwrap();
    assert!(
        round.started_over && round.sent_back.is_empty(),
        "{round:?}"
    );
    assert_eq!(stacks.gates(), 0);
    let before = stacks.quick_checks();
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.sent_back, [broken], "{round:?}");
    assert_eq!(landings(&round), [[one, two]], "{round:?}");
    let checked = stacks.checked_quickly.borrow()[before..].to_vec();
    let expected: [&[u64]; 4] = [&[broken], &[], &[broken], &[one, two]];
    assert_eq!(checked, expected);
}

#[test]
fn one_that_only_the_full_check_fails_is_found_by_halving_beside_one_the_quick_check_fails() {
    let stacks = Stacks::new();
    for file in ["one.txt", BAD, "three.txt", DOES_NOT_COMPILE, "five.txt"] {
        stacks.finishes(file);
    }
    let round = stacks.round_of(&mut stacks.quick_lander());
    assert_eq!(round.sent_back, [4, 2], "{round:?}");
    for number in [1, 3, 5] {
        stacks.assert_merged(number);
    }
    assert!(stacks.gated.borrow().contains(&stacks.tip()));
    let comments = stacks.comments();
    let said_by_the_gate = comments.iter().filter(|said| said.contains(GATE_SAYS));
    assert_eq!(said_by_the_gate.count(), 1, "{comments:?}");
}

#[test]
fn a_branch_that_fails_the_quick_check_sends_nothing_back_and_takes_what_mends_it() {
    let stacks = Stacks::new();
    stacks
        .fails_quickly
        .set(|tree| !tree.join("mends.txt").exists() || does_not_compile(tree));
    stacks.finishes("one.txt");
    stacks.finishes("two.txt");
    let mut lander = stacks.quick_lander();
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.fail_with_the_branch, [1, 2], "{round:?}");
    assert!(round.sent_back.is_empty() && !round.look_again_now());
    assert_eq!((stacks.failures_posted(), stacks.gates()), (0, 0));
    assert_eq!(stacks.quick_checks(), 4, "the branch is checked once");
    stacks.finishes("mends.txt");
    stacks.finishes(DOES_NOT_COMPILE);
    let round = stacks.round_of(&mut lander);
    stacks.assert_merged(3);
    assert_eq!(round.sent_back, [4], "{round:?}");
    stacks.assert_sent_back_once_by_the_quick_check();
    stacks.round_of(&mut lander);
    stacks.assert_merged(1);
    stacks.assert_merged(2);
}

#[test]
fn a_branch_that_only_the_full_check_fails_shields_nothing_the_quick_check_fails() {
    let stacks = Stacks::new();
    stacks.fails.set(|_| true);
    stacks.finishes("one.txt");
    stacks.finishes(DOES_NOT_COMPILE);
    let round = stacks.round_of(&mut stacks.quick_lander());
    assert_eq!(round.fail_with_the_branch, [1], "{round:?}");
    assert_eq!(round.sent_back, [2], "{round:?}");
    stacks.assert_sent_back_once_by_the_quick_check();
}

#[test]
fn a_quick_check_that_flakes_once_sends_nothing_back() {
    for (count, flaking) in [(1, 1), (3, 1), (3, 3)] {
        let stacks = Stacks::new();
        for number in 1..=count {
            stacks.finishes(&format!("part-{number}.txt"));
        }
        let mut lander = stacks.quick_lander();
        for _ in 0..2 {
            lander
                .round(&mut |asked: &ToGate<'_>| {
                    let gated = stacks.gate(asked);
                    let flakes =
                        asked.check == StackGate::Quick && stacks.quick_checks() == flaking;
                    Ok::<_, lane::Error>(if flakes {
                        Gated::Failed {
                            why: String::from("exit code 101"),
                            output: String::from("the network was away"),
                            failed_tests: Vec::new(),
                        }
                    } else {
                        gated
                    })
                })
                .unwrap();
        }
        assert_eq!(stacks.failures_posted(), 0, "{count} {flaking}");
        for number in 1..=count {
            stacks.assert_merged(number);
        }
    }
}

#[test]
fn one_the_quick_check_gives_no_verdict_on_is_set_apart_and_the_rest_land_in_one_push() {
    let stacks = Stacks::new();
    stacks.finishes_as_number(3, HEAVY, 4);
    let mut lander = stacks.quick_lander();
    let heavy =
        |asked: &ToGate<'_>| asked.check == StackGate::Quick && asked.tree.join(HEAVY).exists();
    let round = stacks.round_without_a_verdict_when(&mut lander, heavy);
    assert_eq!(round.no_verdict.as_deref(), Some("killed for memory"));
    assert_eq!((stacks.quick_checks(), stacks.gates()), (1, 0));
    let round = stacks.round_without_a_verdict_when(&mut lander, heavy);
    assert_eq!(round.landed.len(), 1, "{round:?}");
    assert_eq!(round.landed[0].pull_requests, [1, 2, 4]);
    assert_eq!(round.without_a_verdict[&3], "killed for memory");
    assert_eq!((stacks.gates(), stacks.failures_posted()), (1, 0));
}

#[test]
fn quick_passes_do_not_hide_that_the_full_check_cannot_run() {
    let stacks = Stacks::new();
    stacks.finishes("one.txt");
    stacks.finishes("two.txt");
    let mut lander = stacks.quick_lander();
    let full = |asked: &ToGate<'_>| asked.check == StackGate::Full;
    for (gates, cannot_run) in [(1, false), (3, true), (4, true)] {
        let round = stacks.round_without_a_verdict_when(&mut lander, full);
        assert_eq!(round.no_verdict.as_deref(), Some("killed for memory"));
        assert_eq!(stacks.gates(), gates);
        assert_eq!(lander.waits_until().is_some(), cannot_run);
    }
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.landed[0].pull_requests, [1, 2], "{round:?}");
    assert_eq!(lander.waits_until(), None);
}

const HEAVY_FOR_THE_FULL_CHECK: &str = "slow.txt";

fn heavy_for_either_check(asked: &ToGate<'_>) -> bool {
    let heavy = match asked.check {
        StackGate::Quick => HEAVY,
        StackGate::NamedTests | StackGate::Full => HEAVY_FOR_THE_FULL_CHECK,
    };
    asked.tree.join(heavy).exists()
}

fn no_full_check_answers(asked: &ToGate<'_>) -> bool {
    asked.check == StackGate::Full || heavy_for_either_check(asked)
}

#[test]
fn a_quick_pass_of_the_branch_does_not_hide_that_the_full_check_cannot_run() {
    for left_out_by_the_quick_check in [HEAVY, DOES_NOT_COMPILE] {
        for anew_each_round in [false, true] {
            let stacks = Stacks::new();
            for file in ["one.txt", "two.txt", left_out_by_the_quick_check] {
                stacks.finishes(file);
            }
            let mut lander = stacks.quick_lander();
            stacks.round_without_a_verdict_when(&mut lander, no_full_check_answers);
            if anew_each_round {
                lander = stacks.quick_lander();
            }
            let round = stacks.round_without_a_verdict_when(&mut lander, no_full_check_answers);
            assert_eq!(round.no_verdict.as_deref(), Some("killed for memory"));
            assert!(
                lander.waits_until().is_some(),
                "{left_out_by_the_quick_check} {anew_each_round}: {round:?}"
            );
            let sent_back = usize::from(left_out_by_the_quick_check == DOES_NOT_COMPILE);
            assert_eq!(stacks.failures_posted(), sent_back);
        }
    }
}

#[test]
fn a_quick_pass_of_the_branch_does_not_keep_whole_a_stack_the_full_check_is_silent_on_again() {
    for left_out_by_the_quick_check in [HEAVY, DOES_NOT_COMPILE] {
        for anew_each_round in [false, true] {
            let stacks = Stacks::new();
            let files = [
                "one.txt",
                HEAVY_FOR_THE_FULL_CHECK,
                left_out_by_the_quick_check,
                "four.txt",
            ];
            let [one, slow, left_out, four] = files.map(|file| stacks.finishes(file));
            let mut lander = stacks.quick_lander();
            let round = stacks.round_without_a_verdict_when(&mut lander, heavy_for_either_check);
            assert!(round.landed.is_empty(), "{round:?}");
            if anew_each_round {
                lander = stacks.quick_lander();
            }
            let round = stacks.round_without_a_verdict_when(&mut lander, heavy_for_either_check);
            assert_eq!(round.no_verdict, None, "{round:?}");
            assert_eq!(round.without_a_verdict[&slow], "killed for memory");
            stacks.assert_merged(one);
            stacks.assert_merged(four);
            stacks.assert_left(left_out);
            assert_eq!(lander.waits_until(), None);
        }
    }
}

const LISTS_B_ONLY_BESIDE_A: &str = "if [ -e part-b.txt ] && [ ! -e part-a.txt ]; then echo 'cannot read a part' >&2; exit 3; fi; cat part-*.txt > listing.txt";
const COMPILING: &str = "compiles\n";
const NOT_COMPILING: &str = "does not compile\n";

fn holds_b_without_a(tree: &Path) -> bool {
    tree.join("part-b.txt").exists() && !tree.join("part-a.txt").exists()
}

fn holds_a_part_that_does_not_compile(tree: &Path) -> bool {
    ["part-a.txt", "part-c.txt", "part-d.txt"]
        .iter()
        .any(|part| {
            std::fs::read_to_string(tree.join(part)).is_ok_and(|text| text == NOT_COMPILING)
        })
}

fn sorts_beside_b(others: &[(&str, &str)], lands: &[u64], first_judged_alone: &str) -> StackRound {
    let stacks = Stacks::new();
    stacks.starts_a_listing();
    stacks.fails.set(holds_b_without_a);
    stacks.fails_quickly.set(holds_a_part_that_does_not_compile);
    let mut parts = vec![("a", NOT_COMPILING), ("b", COMPILING)];
    parts.extend(others);
    for (name, content) in &parts {
        let part = format!("part-{name}.txt");
        stacks.finishes_files("origin/main", name, &[(part.as_str(), content)]);
    }
    let mut lander = stacks
        .lander_that_lists_with("sh", LISTS_B_ONLY_BESIDE_A)
        .quick_check_first(true);
    let (first, capture) = captured(|| stacks.round_of(&mut lander));
    let sorted = capture.named("stack_lander.sorted_by_the_quick_check");
    assert_eq!(sorted[0]["judged_alone"], first_judged_alone);
    let mut landed = landings(&first).concat();
    let mut sent_back = first.sent_back.clone();
    for _ in 1..parts.len() {
        let round = stacks.round_of(&mut lander);
        landed.extend(landings(&round).concat());
        sent_back.extend(round.sent_back);
    }
    sent_back.sort_unstable();
    let mut rest = Vec::from_iter(1..=parts.len() as u64);
    rest.retain(|number| !lands.contains(number));
    assert_eq!((landed.as_slice(), &sent_back), (lands, &rest));
    assert_eq!(stacks.failures_posted(), rest.len());
    assert_eq!(stacks.comments().len(), rest.len());
    assert!(stacks.round_of(&mut lander).did_nothing());
    first
}

#[test]
fn one_whose_file_cannot_be_written_without_what_the_quick_check_leaves_out_is_judged_that_round() {
    let first = sorts_beside_b(&[("c", COMPILING)], &[3], "[2]");
    assert_eq!(first.sent_back, [1, 2], "{first:?}");
}

#[test]
fn one_dropped_from_several_parts_of_a_sort_is_judged_alone_once() {
    sorts_beside_b(&[("c", NOT_COMPILING), ("d", COMPILING)], &[4], "[2]");
}

#[test]
fn one_dropped_from_parts_of_a_sort_that_it_outlasts_is_not_judged_alone_as_well() {
    sorts_beside_b(&[("c", NOT_COMPILING), ("d", NOT_COMPILING)], &[], "[]");
}

#[test]
fn what_a_quick_check_changes_in_the_tree_is_undone_before_the_full_check() {
    let stacks = Stacks::new();
    stacks.finishes("one.txt");
    let round = stacks
        .quick_lander()
        .round(&mut |asked: &ToGate<'_>| {
            let gated = stacks.gate(asked);
            if asked.check == StackGate::Quick {
                std::fs::write(asked.tree.join("one.txt"), "formatted").unwrap();
                std::fs::write(asked.tree.join("left.txt"), "left").unwrap();
            }
            Ok::<_, lane::Error>(gated)
        })
        .unwrap();
    assert_eq!(round.landed[0].pull_requests, [1], "{round:?}");
}

const BUILT: u64 = 1 << 20;
const REMOVED: &str = "stack_lander.removed_ignored_files";

impl Stacks {
    fn ignores_its_builds(&self) {
        support::push_elsewhere(&self.harness.origin, ".gitignore", "target/\n");
    }

    fn target(&self) -> PathBuf {
        let lander = self.harness.state_dir.join(lane::STACK_LANDER_DIR);
        lander.join(lane::STACK_LANDER_TREE).join("target")
    }

    fn gate_that_builds(&self, asked: &ToGate<'_>) -> Gated {
        let target = asked.tree.join("target");
        std::fs::create_dir_all(&target).unwrap();
        let built = target.join(format!("build-{}", self.gates()));
        std::fs::write(&built, vec![7; usize::try_from(BUILT).unwrap()]).unwrap();
        std::fs::File::open(&built).unwrap().sync_all().unwrap();
        self.gate(asked)
    }
}

fn roomy(_: &Path) -> Result<os::Disk, String> {
    Ok(os::Disk {
        free: 500 << 30,
        total: 1000 << 30,
    })
}

fn full(dir: &Path) -> Result<os::Disk, String> {
    Ok(os::Disk {
        free: 1 << 30,
        ..roomy(dir)?
    })
}

fn bytes_in(dir: &Path) -> u64 {
    os::DiskWalk::default().measure(dir).bytes
}

#[test]
fn five_gates_that_each_write_a_new_large_file_leave_the_tree_under_its_bound() {
    let stacks = Stacks::new();
    stacks.ignores_its_builds();
    let bound = BUILT + BUILT / 2;
    let mut lander = stacks
        .lander()
        .most_ignored_bytes(bound)
        .reads_disk_with(roomy);
    let ((), capture) = support::captured(|| {
        for number in 1..=5 {
            stacks.finishes(&format!("part-{number}.txt"));
            lander
                .round(&mut |asked: &ToGate<'_>| {
                    assert!(bytes_in(&stacks.target()) <= bound);
                    Ok::<_, lane::Error>(stacks.gate_that_builds(asked))
                })
                .unwrap();
            stacks.assert_merged(number);
            let left = bytes_in(&stacks.target());
            assert!(left <= bound, "{left} bytes after gate {number}");
        }
    });
    assert_eq!(stacks.gates(), 5);
    let removals = capture.named(REMOVED);
    assert_eq!(removals.len(), 2, "a build is kept while it fits");
    for removal in removals {
        assert_eq!(removal["tree"], lane::STACK_LANDER_TREE);
        let freed: u64 = removal["bytes_freed"].parse().unwrap();
        assert!(freed >= 2 * BUILT, "{freed}");
    }
}

#[test]
fn a_new_lander_removes_what_an_earlier_one_left_past_the_bound() {
    let stacks = Stacks::new();
    stacks.ignores_its_builds();
    stacks.finishes("one.txt");
    let build = |asked: &ToGate<'_>| Ok::<_, lane::Error>(stacks.gate_that_builds(asked));
    let lander = || stacks.lander().reads_disk_with(roomy);
    lander().round(&mut { build }).unwrap();
    assert!(stacks.target().exists());
    let round = lander()
        .most_ignored_bytes(BUILT / 2)
        .round(&mut { build })
        .unwrap();
    assert!(round.did_nothing(), "{round:?}");
    assert!(!stacks.target().exists());
}

#[test]
fn a_disk_that_fills_during_a_gate_loses_the_builds_only_once_the_gate_ended() {
    let stacks = Stacks::new();
    stacks.ignores_its_builds();
    stacks.finishes("one.txt");
    let (full, gating) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
    let mut lander = stacks.lander().reads_disk_with({
        let (full, gating) = (full.clone(), gating.clone());
        move |dir| {
            assert!(!gating.get(), "the lander looks at its tree during a gate");
            if full.get() {
                self::full(dir)
            } else {
                roomy(dir)
            }
        }
    });
    let ((), capture) = support::captured(|| {
        lander
            .round(&mut |asked: &ToGate<'_>| {
                gating.set(true);
                let gated = stacks.gate_that_builds(asked);
                full.set(true);
                assert!(bytes_in(&stacks.target()) >= BUILT);
                gating.set(false);
                Ok::<_, lane::Error>(gated)
            })
            .unwrap();
    });
    stacks.assert_merged(1);
    assert!(!stacks.target().exists());
    assert_eq!(capture.named(REMOVED).len(), 1);
}

#[test]
fn a_full_disk_is_freed_before_the_first_git_command_that_could_fail_on_it() {
    for full_at_the_start in [true, false] {
        let stacks = Stacks::new();
        stacks.ignores_its_builds();
        stacks.finishes(BAD);
        let filled = Rc::new(Cell::new(false));
        let mut lander = stacks.lander().reads_disk_with({
            let filled = filled.clone();
            move |dir| if filled.get() { full(dir) } else { roomy(dir) }
        });
        let git_fails_from_now_on = || {
            assert!(bytes_in(&stacks.target()) >= BUILT);
            filled.set(true);
            let nowhere = stacks.harness.dir.path().join("nowhere");
            support::git(
                &stacks.harness.root,
                &["remote", "set-url", "origin", nowhere.to_str().unwrap()],
            );
        };
        if full_at_the_start {
            let stopped = lander.round(&mut |asked: &ToGate<'_>| {
                stacks.gate_that_builds(asked);
                Ok::<_, lane::Error>(Gated::Stopped {
                    why: String::from("told to stop"),
                })
            });
            assert!(stopped.unwrap().no_verdict.is_some());
            git_fails_from_now_on();
        }
        let round = lander.round(&mut |asked: &ToGate<'_>| {
            assert!(!full_at_the_start, "the fetch before this gate fails");
            let gated = stacks.gate_that_builds(asked);
            git_fails_from_now_on();
            Ok::<_, lane::Error>(gated)
        });
        assert!(round.is_err(), "{round:?}");
        assert!(!stacks.target().exists(), "{full_at_the_start}");
    }
}

#[test]
fn a_disk_that_fills_while_a_gate_waits_to_start_loses_the_builds_before_it_starts() {
    let stacks = Stacks::new();
    stacks.ignores_its_builds();
    let filled = Rc::new(Cell::new(false));
    let mut lander = stacks.lander().reads_disk_with({
        let filled = filled.clone();
        move |dir| if filled.get() { full(dir) } else { roomy(dir) }
    });
    for number in 1..=2 {
        stacks.finishes(&format!("part-{number}.txt"));
        lander
            .round(&mut |asked: &ToGate<'_>| {
                (asked.free_a_low_disk_before_the_start)();
                if number == 2 {
                    assert!(stacks.target().exists(), "a build is kept while it fits");
                    filled.set(true);
                    (asked.free_a_low_disk_before_the_start)();
                    assert!(!stacks.target().exists());
                }
                Ok::<_, lane::Error>(stacks.gate_that_builds(asked))
            })
            .unwrap();
        stacks.assert_merged(number);
    }
}

#[test]
fn a_round_whose_gate_was_lost_or_stopped_removes_nothing() {
    for lost in [true, false] {
        let stacks = Stacks::new();
        stacks.ignores_its_builds();
        stacks.finishes("one.txt");
        let mut lander = stacks.lander().most_ignored_bytes(0).reads_disk_with(roomy);
        let round = lander.round(&mut |asked: &ToGate<'_>| {
            stacks.gate_that_builds(asked);
            if lost {
                return Err(lane::Error::StackLanderTaken {
                    branch: String::from("main"),
                });
            }
            Ok(Gated::Stopped {
                why: String::from("told to stop"),
            })
        });
        assert_eq!(round.is_err(), lost);
        assert_eq!(stacks.gates(), 1, "nothing is gated after it");
        assert!(bytes_in(&stacks.target()) >= BUILT);
    }
}

#[test]
fn a_stack_holds_at_most_its_bound() {
    let stacks = Stacks::new();
    for file in ["one.txt", "two.txt", "three.txt"] {
        stacks.finishes(file);
    }
    let round = stacks.round_of(&mut stacks.lander().most(2));
    assert_eq!(round.landed[0].pull_requests, [1, 2]);
    assert!(round.look_again_now());
    stacks.assert_left(3);
}

#[test]
fn one_machine_holds_one_stack_lander_for_a_branch() {
    let harness = Harness::new();
    let held = lane::hold_stack_lander(&harness.state_dir, "main").unwrap();
    assert!(matches!(
        lane::hold_stack_lander(&harness.state_dir, "main"),
        Err(lane::Error::StackLanderTaken { branch }) if branch == "main"
    ));
    drop(held);
    lane::hold_stack_lander(&harness.state_dir, "main").unwrap();
}

#[test]
fn the_heads_of_a_stack_are_said_to_be_checked_only_while_its_gate_runs_however_it_ends() {
    let no_verdict = || Gated::NoVerdict {
        why: String::from("it was killed"),
    };
    let stopped = || Gated::Stopped {
        why: String::from("its run is closed"),
    };
    let failed = || Gated::Failed {
        why: String::from("exit code 101"),
        output: String::from(GATE_SAYS),
        failed_tests: Vec::new(),
    };
    let endings: [&dyn Fn() -> Result<Gated, lane::Error>; 5] = [
        &|| Ok(Gated::Passed { job: JobId(1) }),
        &|| Ok(failed()),
        &|| Ok(no_verdict()),
        &|| Ok(stopped()),
        &|| {
            Err(lane::Error::StackLanderTaken {
                branch: String::from("main"),
            })
        },
    ];
    for (at, ends) in endings.iter().enumerate() {
        let stacks = Stacks::new();
        stacks.starts_a_list();
        let mut heads = ["zebra", "apple"].map(|line| stacks.finishes_adding(line).1);
        heads.sort();
        let left_out = stacks.finishes_with(LIST, "nothing in common\n");
        let mut gates = 0;
        let mut lander = stacks.lander_with(puts_the_base_branchs_line_first_or_gives_up);
        let _ = lander.round(&mut |asked: &ToGate<'_>| {
            let said: Vec<String> = stacks
                .said_to_be_checked()
                .into_iter()
                .map(|(head, _)| head)
                .collect();
            if gates == 0 {
                assert_eq!(said, heads, "ending {at}");
                assert!(!said.contains(&stacks.gh.head_of(left_out)));
            }
            assert_eq!(said.len(), asked.pull_requests.len(), "ending {at}");
            gates += 1;
            ends()
        });
        assert!(gates > 0, "ending {at}");
        assert_eq!(stacks.said_to_be_checked(), [], "ending {at}");
    }
}

fn puts_the_base_branchs_line_first_or_gives_up(
    tree: &Path,
    files: &[String],
) -> Result<(), String> {
    let theirs = support::git(tree, &["show", &format!(":2:{LIST}")]);
    if theirs.starts_with("nothing") {
        return Err(String::from("cannot settle it"));
    }
    puts_the_base_branchs_line_first(tree, files)
}

#[test]
fn a_long_gate_says_again_what_it_checks_before_what_it_said_runs_out() {
    let stacks = Stacks::new();
    stacks.finishes("one.txt");
    let head = stacks.gh.head_of(1);
    let now = Rc::new(Cell::new(jiff::Timestamp::UNIX_EPOCH));
    let reads = now.clone();
    let mut lander = stacks.lander().reads_clock_with(move || reads.get());
    let said_until = |at: jiff::Timestamp| [(head.clone(), (at + BEING_CHECKED_FOR).as_second())];
    lander
        .round(&mut |asked: &ToGate<'_>| {
            for _ in 0..4 {
                let said_at = now.get();
                (asked.say_it_is_still_checked)();
                assert_eq!(stacks.said_to_be_checked(), said_until(said_at));
                now.set(said_at + SAID_AGAIN_EVERY);
                (asked.say_it_is_still_checked)();
                assert_eq!(stacks.said_to_be_checked(), said_until(now.get()));
            }
            Ok::<_, lane::Error>(Gated::Passed { job: JobId(1) })
        })
        .unwrap();
    stacks.assert_merged(1);
}

#[test]
fn a_gate_runs_and_lands_though_no_remote_ref_can_say_what_it_checks() {
    let stacks = Stacks::new();
    stacks.finishes("one.txt");
    let hook = stacks.harness.origin.join("hooks/update");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    os::write_program(
        &hook,
        format!("#!/bin/sh\ncase \"$1\" in {BEING_CHECKED_REFS}*) exit 1 ;; esac\n"),
    )
    .unwrap();
    stacks.round();
    assert_eq!(stacks.said_to_be_checked(), []);
    stacks.assert_merged(1);
}

#[test]
fn a_head_is_said_to_be_checked_until_it_landed_on_its_own_pass_or_an_earlier_one() {
    for passes in [
        Gated::Passed { job: JobId(1) },
        Gated::PassedBefore {
            job: JobId(1),
            by: StackGate::Full,
        },
    ] {
        let stacks = Stacks::new();
        stacks.finishes("one.txt");
        let head = stacks.gh.head_of(1);
        let said_as_it_landed = stacks.harness.origin.join("said-as-it-landed");
        let hook = stacks.harness.origin.join("hooks/update");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        os::write_program(
            &hook,
            format!(
                "#!/bin/sh\nif [ \"$1\" = refs/heads/main ]; then git for-each-ref {BEING_CHECKED_REFS} > '{}'; fi\n",
                said_as_it_landed.display()
            ),
        )
        .unwrap();
        stacks
            .lander()
            .round(&mut |_: &ToGate<'_>| Ok::<_, lane::Error>(passes.clone()))
            .unwrap();
        stacks.assert_merged(1);
        let said = std::fs::read_to_string(&said_as_it_landed).unwrap();
        assert!(said.contains(&head), "{passes:?}: {said}");
        assert_eq!(stacks.said_to_be_checked(), [], "{passes:?}");
    }
}

#[test]
fn a_new_lander_takes_back_what_a_killed_one_said_and_leaves_what_another_machine_said() {
    let stacks = Stacks::new();
    stacks.finishes("one.txt");
    support::quiet_crashes();
    let killed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        stacks
            .lander()
            .round(&mut |_: &ToGate<'_>| -> Result<Gated, lane::Error> {
                std::panic::panic_any("killed during the gate")
            })
    }));
    assert!(killed.is_err());
    assert_eq!(stacks.said_to_be_checked().len(), 1);
    let elsewhere = format!("{BEING_CHECKED_REFS}main/{}/99", stacks.tip());
    support::git(&stacks.harness.origin, &["update-ref", &elsewhere, "main"]);
    stacks.gh.has_status(&stacks.gh.head_of(1), GATE, "failure");
    let tip = stacks.tip();
    assert!(stacks.round().did_nothing());
    assert_eq!(stacks.said_to_be_checked(), [(tip, 99)]);
}

fn goes_on_after_being_killed(stacks: &Stacks, at: Option<u32>) {
    let mut lander = stacks.lander();
    stacks.round_of(&mut lander);
    stacks.gh.notices_pushed_merges();
    while stacks.round_of(&mut lander).look_again_now() {}
    stacks.assert_merged(1);
    stacks.assert_left(2);
    assert!(
        stacks.gated.borrow().contains(&stacks.tip()),
        "killed after command {at:?}"
    );
    assert_eq!(stacks.failures_posted(), 1, "killed after command {at:?}");
    assert!(
        (1..=2).contains(&stacks.comments().len()),
        "killed after command {at:?}"
    );
}

#[test]
fn killed_after_any_command_and_started_again_the_lander_lands_each_pull_request_once() {
    for notices_late in [false, true] {
        let one_good_and_one_bad = || {
            let stacks = Stacks::new();
            let (gated, put_back) = (stacks.gated.clone(), stacks.gated.clone());
            remember(
                move || gated.borrow().clone(),
                move |seen| put_back.borrow_mut().clone_from(seen),
            );
            stacks.finishes("one.txt");
            stacks.finishes(BAD);
            if notices_late {
                stacks.gh.has_not_noticed_pushed_merges();
            }
            stacks
        };
        let killed = at_every_chosen_point(
            |commands| {
                assert!(commands.passed > 32, "{commands}");
                commands
            },
            one_good_and_one_bad,
            |stacks, _| {
                support::after_each_command(|_| pass_a_point(), || stacks.round());
            },
            goes_on_after_being_killed,
        );
        assert!(killed.len() > 10, "{}", killed.len());
    }
}

#[test]
fn a_review_by_an_account_the_factory_does_not_read_keeps_no_pull_request_from_landing() {
    for (words_from, lands) in [
        (WordsFrom::Everyone, false),
        (WordsFrom::SignedInAccountAnd(&["Reviewer"]), false),
        (WordsFrom::SignedInAccount, true),
        (WordsFrom::Nobody, true),
    ] {
        let mut stacks = Stacks::new();
        stacks.gh.words_from = words_from;
        let number = stacks.finishes("part-1.txt");
        let head = stacks.gh.head_of(number);
        stacks.gh.written(
            "PRR_1",
            r#""author":{"login":"reviewer","__typename":"User"},"editor":null,"lastEditedAt":null"#,
        );
        std::fs::write(
            stacks.gh.pr(number).join("reviews"),
            format!(
                r#"[{{"id":"PRR_1","author":{{"login":"reviewer"}},"body":"wait","state":"CHANGES_REQUESTED","commit":{{"oid":"{head}"}}}}]"#
            ),
        )
        .unwrap();
        assert_eq!(!stacks.round().landed.is_empty(), lands, "{words_from:?}");
    }
}

#[test]
fn a_pull_request_that_holds_a_dropped_commit_is_told_so_once_and_lands_when_let_through() {
    let stacks = Stacks::new();
    let dropped = stacks.pushes("main", "origin/main", "dropped.txt", "a bad landing");
    let number = stacks.finishes("one.txt");
    support::moves_the_branch_back(&stacks.harness.origin);
    std::fs::write(stacks.gh.state.join("moved_back_from"), &dropped).unwrap();
    let before = stacks.tip();
    let mut lander = stacks.lander();
    assert_eq!(stacks.round_of(&mut lander).sent_back, [number]);
    assert!(stacks.round_of(&mut lander).did_nothing());
    assert!(stacks.round().did_nothing());
    assert_eq!((stacks.gates(), stacks.failures_posted()), (0, 1));
    assert_eq!(stacks.tip(), before);
    let comments = stacks.comments();
    assert_eq!(comments.len(), 1);
    assert!(comments[0].contains(&dropped), "{}", comments[0]);
    let (_, push) = comments[0].split_once("```sh\ngit ").unwrap();
    let push = push.split(" &&").next().unwrap();
    let args: Vec<&str> = push.split(' ').collect();
    support::git(&stacks.writer, &["fetch", "-q", "origin", "wf/one.txt"]);
    support::git(&stacks.writer, &args);
    let head = stacks.gh.head_of(number);
    stacks.gh.has_status(&head, STACK_LANDER_STATUS, "success");
    stacks.round_of(&mut lander);
    stacks.assert_merged(number);
}

#[test]
fn a_dropped_tip_that_could_not_be_fetched_holds_the_round_and_is_asked_for_again() {
    let stacks = Stacks::new();
    let older = stacks.pushes("main", "origin/main", "older.txt", "a bad landing");
    let number = stacks.finishes("one.txt");
    let newer = stacks.pushes("main", "origin/main", "newer.txt", "another");
    support::moves_the_branch_back(&stacks.harness.origin);
    support::moves_the_branch_back(&stacks.harness.origin);
    std::fs::write(stacks.gh.state.join("moved_back_from"), &newer).unwrap();
    let before = stacks.tip();
    let scratch = stacks.harness.dir.path();
    let upload_pack = scratch.join("drops-the-third-connection.sh");
    std::fs::write(
        &upload_pack,
        format!(
            "cd {} || exit 1\nif mkdir lists-heard-remarks 2>/dev/null; then exec git-upload-pack \"$@\"; fi\nif mkdir fetches-the-branch 2>/dev/null; then exec git-upload-pack \"$@\"; fi\nif mkdir fetches-a-dropped-tip 2>/dev/null; then echo 'the connection dropped' >&2; exit 1; fi\nexec git-upload-pack \"$@\"\n",
            scratch.display()
        ),
    )
    .unwrap();
    let root = &stacks.harness.root;
    let runs = format!("sh {}", upload_pack.display());
    support::git(root, &["config", "remote.origin.uploadpack", &runs]);
    let mut lander = stacks.lander();
    let failed = lander
        .round(&mut |asked: &ToGate<'_>| Ok::<_, lane::Error>(stacks.gate(asked)))
        .unwrap_err()
        .to_string();
    assert!(failed.contains("the connection dropped"), "{failed}");
    assert!(failed.contains(&newer), "{failed}");
    assert_eq!((stacks.gates(), stacks.comments().len()), (0, 0));
    assert_eq!(stacks.round_of(&mut lander).sent_back, [number]);
    assert_eq!((stacks.gates(), stacks.tip()), (0, before));
    stacks.assert_left(number);
    let comments = stacks.comments();
    assert_eq!(comments.len(), 1);
    assert!(comments[0].contains(&older), "{}", comments[0]);
}

#[test]
fn a_dropped_tip_the_remote_no_longer_has_keeps_no_pull_request_from_landing() {
    let stacks = Stacks::new();
    let gone = stacks.pushes("main", "origin/main", "gone.txt", "a bad landing");
    let origin = &stacks.harness.origin;
    support::moves_the_branch_back(origin);
    support::git(origin, &["prune", "--expire=now"]);
    support::git(&stacks.writer, &["fetch", "-q", "origin"]);
    let number = stacks.finishes("one.txt");
    std::fs::write(stacks.gh.state.join("moved_back_from"), &gone).unwrap();
    assert_eq!(stacks.round().landed.len(), 1);
    stacks.assert_merged(number);
}

const UNIT_SUITE: &str = "unit-suite";
const STACK_SUITE: &str = "stack-suite";
const QUICK_SUITE: &str = "quick-suite";
const TOOLCHAIN: &str = "toolchain.txt";

fn unit_suite() -> RunCheck {
    RunCheck {
        red_at_base: Some(WhenRedAtBase::SameExit),
        ..run_check("suite", UNIT_SUITE)
    }
}

fn stack_suite() -> RunCheck {
    run_check("suite", STACK_SUITE)
}

fn quick_suite() -> RunCheck {
    run_check("quick", QUICK_SUITE)
}

struct Unit {
    number: u64,
    head: String,
    job: JobId,
}

impl Stacks {
    fn unit_finishes(&self, file: &str, exit: i32) -> Unit {
        let harness = &self.harness;
        harness.check_ends(UNIT_SUITE, vec![exited(exit)]);
        harness.plan(SessionPlan::writes(file, "text"));
        let claim = harness.claim(file);
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        let Said::Done { candidate, .. } =
            cx.session(&workspace, &support::ask("write it")).unwrap()
        else {
            panic!("the session did not finish {file}");
        };
        let verdict = cx.check(&workspace, &candidate, &[Check::Run(unit_suite())]);
        let Verdict::Pass(checked) = verdict.unwrap() else {
            panic!("the unit's gate did not pass {file}");
        };
        assert_eq!(checked.red_at_base().is_empty(), exit == 0);
        let job = harness.sql().query_row(
            "SELECT json_extract(result, '$.job') FROM effect WHERE unit = ?1 AND kind = 'check' ORDER BY id LIMIT 1",
            [claim.unit.id.0],
            |row| row.get(0),
        );
        let head = checked.commit().to_owned();
        let branch = format!("wf/{file}");
        let onto = format!("{head}:refs/heads/{branch}");
        support::git(&workspace.path, &["push", "-q", "origin", &onto]);
        self.gh.run(&[
            "pr", "create", "--base", "main", "--head", &branch, "--title", file, "--body", "",
        ]);
        self.gh.status(&head, GATE, "success");
        self.a_moment_later();
        Unit {
            number: u64::try_from(self.gh.pull_requests().len()).unwrap(),
            head,
            job: JobId(job.unwrap()),
        }
    }

    fn a_moment_later(&self) {
        self.harness.clock.advance(SignedDuration::from_secs(1));
    }

    fn another_unit_checks(&self, commit: &str, exit: i32) {
        let harness = &self.harness;
        harness.check_ends(UNIT_SUITE, vec![exited(exit)]);
        let claim = harness.claim("judge one commit");
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace_at_tip().unwrap();
        cx.measure_at(&workspace, commit, &[unit_suite()]).unwrap();
        self.a_moment_later();
    }

    fn an_owner_asks(&self, commit: &str, check: RunCheck) -> lane::OwnerCheckRun {
        let harness = &self.harness;
        let checkout = harness.dir.path().join("owners-checkout");
        let path = checkout.to_str().unwrap();
        support::git(&harness.root, &["fetch", "-q", "origin"]);
        support::git(
            &harness.root,
            &["worktree", "add", "-q", "--detach", path, commit],
        );
        let run = OwnerSession::new(harness, &checkout, "claude-session-1", check).runs();
        self.a_moment_later();
        run
    }

    fn an_earlier_lander_gated(&self, commit: &str, exit: i32) {
        self.an_earlier_lander_ran(&stack_suite(), commit, exited(exit));
    }

    fn an_earlier_lander_ran(&self, check: &RunCheck, commit: &str, ends: Observed) -> JobId {
        let harness = &self.harness;
        harness.check_ends(check.command.last().unwrap(), vec![ends]);
        let now = harness.clock.now();
        let request = Request {
            sandbox: None,
            command: check.command.clone(),
            dir: harness.root.clone(),
            env: Default::default(),
            output_dir: harness.state_dir.join(lane::JOBS_DIR),
            merge_check: true,
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            stop_timeout: std::time::Duration::from_secs(1),
            time_limit: None,
            tag: Some(lane::stack_gate_job_tag(None, commit, now)),
        };
        let mut store = harness.store();
        let mut jobs = Jobs::new(&mut store, &*harness.os);
        let id = jobs.launch(&request, "stack-lander", now).unwrap().id;
        assert!(jobs.observe(id, now).unwrap().state.is_final());
        self.a_moment_later();
        id
    }

    fn passed_before(&self, asked: &ToGate<'_>) -> Option<Gated> {
        self.passed_before_by(&stack_suite(), &quick_suite(), asked)
    }

    fn passed_before_by(
        &self,
        full: &RunCheck,
        quick: &RunCheck,
        asked: &ToGate<'_>,
    ) -> Option<Gated> {
        let checks = StackChecks {
            full,
            same_as_full: &[unit_suite()],
            quick: Some(quick),
        };
        lane::passed_before(&mut self.harness.store(), &*self.harness.os, &checks, asked).unwrap()
    }

    fn round_with_passes_counted(&self) -> StackRound {
        self.round_with_passes_counted_by(&mut self.lander())
    }

    fn round_with_passes_counted_by(&self, lander: &mut StackLander) -> StackRound {
        lander
            .round(&mut |asked: &ToGate<'_>| {
                Ok::<_, lane::Error>(
                    self.passed_before(asked)
                        .unwrap_or_else(|| self.gate(asked)),
                )
            })
            .unwrap()
    }
}

#[test]
fn a_lone_pull_request_lands_on_its_units_pass_of_the_same_files_and_the_log_names_that_job() {
    let stacks = Stacks::new();
    let unit = stacks.unit_finishes("one.txt", 0);
    let (round, capture) = captured(|| stacks.round_with_passes_counted());
    assert_eq!(round.landed.len(), 1, "{round:?}");
    assert_eq!(stacks.gates(), 0);
    stacks.assert_merged(unit.number);
    let gated = capture.named("stack_lander.gated");
    assert_eq!(gated.len(), 1);
    assert_eq!(gated[0]["verdict"], "passed_before");
    assert_eq!(gated[0]["relied_on_job"], unit.job.to_string());
}

#[test]
fn one_left_after_the_quick_check_sorts_a_stack_lands_on_its_units_pass_with_no_full_check() {
    let stacks = Stacks::new();
    let passed = stacks.unit_finishes("one.txt", 0).number;
    let broken = stacks.finishes(DOES_NOT_COMPILE);
    let round = stacks.round_with_passes_counted_by(&mut stacks.quick_lander());
    assert_eq!(round.landed.len(), 1, "{round:?}");
    assert_eq!(round.landed[0].pull_requests, [passed]);
    assert_eq!(round.sent_back, [broken]);
    assert_eq!(stacks.gates(), 0);
    let checked = stacks.checked_quickly.borrow().clone();
    assert!(!checked.contains(&vec![passed]), "{checked:?}");
    stacks.assert_sent_back_once_by_the_quick_check();
}

#[test]
fn a_gate_let_through_because_the_base_fails_too_is_no_pass_to_land_on() {
    let stacks = Stacks::new();
    let unit = stacks.unit_finishes("one.txt", 1);
    stacks.round_with_passes_counted();
    assert_eq!(stacks.gates(), 1);
    stacks.assert_merged(unit.number);
}

#[test]
fn a_gate_let_through_because_the_base_fails_too_is_no_pass_for_an_owners_session() {
    let stacks = Stacks::new();
    let unit = stacks.unit_finishes("one.txt", 1);
    let answer = stacks.an_owner_asks(&unit.head, unit_suite());
    assert_eq!(answer.verdict(), "fail", "{answer:?}");
    assert_ne!(answer.job(), Some(unit.job));
}

#[test]
fn an_owners_pass_lands_nothing_on_its_own_and_its_failure_ends_a_units_pass() {
    let stacks = Stacks::new();
    let number = stacks.finishes("one.txt");
    let head = stacks.gh.head_of(number);
    stacks.harness.check_ends(STACK_SUITE, vec![exited(0)]);
    let answer = stacks.an_owner_asks(&head, stack_suite());
    assert_eq!(answer.verdict(), "pass");
    stacks.round_with_passes_counted();
    assert_eq!(stacks.gates(), 1);
    stacks.assert_merged(number);

    let stacks = Stacks::new();
    let unit = stacks.unit_finishes("one.txt", 0);
    stacks.harness.check_ends(STACK_SUITE, vec![exited(1)]);
    let answer = stacks.an_owner_asks(&unit.head, stack_suite());
    assert_eq!(answer.verdict(), "fail");
    stacks.round_with_passes_counted();
    assert_eq!(stacks.gates(), 1);
}

#[test]
fn a_merge_that_differs_from_the_passed_files_in_one_byte_is_gated() {
    let stacks = Stacks::new();
    let unit = stacks.unit_finishes("one.txt", 0);
    support::push_elsewhere(&stacks.harness.origin, "other.txt", "x");
    stacks.round_with_passes_counted();
    assert_eq!(stacks.gates(), 1);
    stacks.assert_merged(unit.number);
}

#[test]
fn a_pass_does_not_count_once_a_unit_or_a_stack_gate_failed_on_the_same_files() {
    type FailsLater = fn(&Stacks, &Unit);
    let later: [(&str, FailsLater); 2] = [
        ("a unit", |stacks, unit| {
            stacks.another_unit_checks(&unit.head, 1);
        }),
        ("a stack gate", |stacks, unit| {
            stacks.an_earlier_lander_gated(&unit.head, 1);
        }),
    ];
    for (who, fails) in later {
        let stacks = Stacks::new();
        let unit = stacks.unit_finishes("one.txt", 0);
        fails(&stacks, &unit);
        stacks.round_with_passes_counted();
        assert_eq!(stacks.gates(), 1, "{who} failed later");
    }
}

#[test]
fn a_pass_counts_again_after_a_failure_and_a_stack_gates_failure_on_other_files_hides_none() {
    let stacks = Stacks::new();
    let unit = stacks.unit_finishes("one.txt", 0);
    stacks.another_unit_checks(&unit.head, 1);
    stacks.an_earlier_lander_gated(&unit.head, 1);
    stacks.another_unit_checks(&unit.head, 0);
    stacks.an_earlier_lander_gated(&stacks.tip(), 1);
    stacks.round_with_passes_counted();
    assert_eq!(stacks.gates(), 0);
    stacks.assert_merged(unit.number);
}

#[test]
fn a_stack_of_several_is_gated_though_each_of_its_units_passed() {
    let stacks = Stacks::new();
    let units = ["one.txt", "two.txt"].map(|file| stacks.unit_finishes(file, 0));
    stacks.round_with_passes_counted();
    assert_eq!(stacks.gates(), 1);
    for unit in units {
        stacks.assert_merged(unit.number);
    }
}

#[test]
fn a_landing_on_an_earlier_pass_does_not_show_that_the_gate_can_run_on_this_machine() {
    let stacks = Stacks::new();
    let passed = stacks.unit_finishes("one.txt", 0).number;
    let silent = stacks.finishes("two.txt");
    let mut asked_for = Vec::new();
    let round = stacks
        .lander()
        .round(&mut |asked: &ToGate<'_>| {
            if let Some(passed) = stacks.passed_before(asked) {
                return Ok::<_, lane::Error>(passed);
            }
            asked_for.push(asked.pull_requests.to_vec());
            Ok(match asked.pull_requests.len() {
                2 => Gated::Failed {
                    why: String::from("exit code 101"),
                    output: String::from(GATE_SAYS),
                    failed_tests: Vec::new(),
                },
                _ => Gated::NoVerdict {
                    why: String::from("killed for memory"),
                },
            })
        })
        .unwrap();
    stacks.assert_merged(passed);
    assert_eq!(asked_for, [vec![passed, silent], vec![silent], vec![]]);
    assert_eq!(round.without_a_verdict.len(), 0, "{round:?}");
    assert!(round.no_verdict.is_some(), "{round:?}");
}

fn relied_on_in(line: &support::Fields) -> (String, String) {
    (
        line["relied_on_job"].clone(),
        line["relied_on_check"].clone(),
    )
}

struct Checked {
    round: StackRound,
    branch_alone: Vec<StackGate>,
    relied_on: Vec<(String, String)>,
    from_memory: Vec<(String, String)>,
}

impl Stacks {
    fn the_toolchain_is(&self, said: &str) {
        std::fs::write(self.harness.dir.path().join(TOOLCHAIN), said).unwrap();
    }

    fn lander_that_reads_the_toolchain(&self) -> StackLander {
        let clock = self.harness.clock.clone();
        let file = self.harness.dir.path().join(TOOLCHAIN);
        let command = [String::from("cat"), file.to_str().unwrap().to_owned()];
        let path = std::env::var("PATH").unwrap();
        self.quick_lander()
            .reads_clock_with(move || clock.now())
            .toolchain(&command, [(String::from("PATH"), path)].into())
    }

    fn lands_one(&self, lander: &mut StackLander) {
        let number = self.finishes("one.txt");
        self.round_of_jobs(lander, &stack_suite(), &quick_suite());
        self.assert_merged(number);
    }

    fn round_of_jobs(
        &self,
        lander: &mut StackLander,
        full: &RunCheck,
        quick: &RunCheck,
    ) -> Checked {
        let mut branch_alone = Vec::new();
        let began_at = self.tip();
        let mut started_now = Vec::new();
        let (round, capture) = captured(|| {
            lander
                .round(&mut |asked: &ToGate<'_>| {
                    if let Some(passed) = self.passed_before_by(full, quick, asked) {
                        return Ok::<_, lane::Error>(passed);
                    }
                    let killed = self.killed_in_the_full_check.get();
                    if asked.check == StackGate::Full
                        && killed.is_some_and(|killed| asked.pull_requests == [killed])
                    {
                        return Ok(Gated::NoVerdict {
                            why: String::from("killed for memory"),
                        });
                    }
                    if asked.pull_requests.is_empty() {
                        branch_alone.push(asked.check);
                    }
                    let gated = self.gate(asked);
                    let check = match asked.check {
                        StackGate::Quick => quick,
                        StackGate::NamedTests | StackGate::Full => full,
                    };
                    let exit = i32::from(!matches!(gated, Gated::Passed { .. }));
                    let job = self.an_earlier_lander_ran(check, asked.commit, exited(exit));
                    started_now.push(job.to_string());
                    Ok(match gated {
                        Gated::Passed { .. } => Gated::Passed { job },
                        gated => gated,
                    })
                })
                .unwrap()
        });
        let mut relied_on: Vec<_> = capture
            .named("stack_lander.gated")
            .into_iter()
            .filter(|gated| gated["pull_requests"] == "[]" && gated["verdict"] == "passed_before")
            .filter(|gated| gated["commit"] == began_at)
            .map(|line| relied_on_in(&line))
            .filter(|(job, _)| !started_now.contains(job))
            .collect();
        relied_on.dedup();
        let from_memory = capture
            .named("stack_lander.branch_passed_before")
            .into_iter()
            .map(|line| relied_on_in(&line))
            .collect();
        Checked {
            round,
            branch_alone,
            relied_on,
            from_memory,
        }
    }

    fn a_stack_fails_the_quick_check(&self, lander: &mut StackLander) -> Checked {
        self.a_stack_fails(lander, &stack_suite(), &quick_suite())
    }

    fn a_stack_fails(
        &self,
        lander: &mut StackLander,
        full: &RunCheck,
        quick: &RunCheck,
    ) -> Checked {
        let broken = self.finishes(DOES_NOT_COMPILE);
        let good = self.finishes("good.txt");
        let checked = self.round_of_jobs(lander, full, quick);
        self.assert_left(broken);
        self.assert_merged(good);
        checked
    }

    fn last_job(&self) -> String {
        let last: i64 = self
            .harness
            .sql()
            .query_row("SELECT max(id) FROM job", [], |row| row.get(0))
            .unwrap();
        last.to_string()
    }
}

#[test]
fn a_new_lander_takes_the_branch_an_earlier_one_landed_as_passing_and_the_log_names_that_job() {
    let stacks = Stacks::new();
    stacks.the_toolchain_is("1.0");
    stacks.lands_one(&mut stacks.lander_that_reads_the_toolchain());
    let full = stacks.last_job();
    let mut lander = stacks.lander_that_reads_the_toolchain();
    let checked = stacks.a_stack_fails_the_quick_check(&mut lander);
    assert_eq!(checked.branch_alone, []);
    assert_eq!(checked.relied_on, [(full, String::from("full"))]);
}

#[test]
fn a_branch_whose_files_passed_only_the_quick_check_is_not_checked_quickly_again() {
    let stacks = Stacks::new();
    stacks.the_toolchain_is("1.0");
    let mut lander = stacks.lander_that_reads_the_toolchain();
    stacks.lands_one(&mut lander);
    support::push_elsewhere(&stacks.harness.origin, "pushed.txt", "by hand");
    let quick = stacks.an_earlier_lander_ran(&quick_suite(), &stacks.tip(), exited(0));
    let checked = stacks.a_stack_fails_the_quick_check(&mut lander);
    assert_eq!(checked.branch_alone, []);
    let relied_on = (quick.to_string(), String::from("quick"));
    assert_eq!(checked.relied_on, [relied_on]);
}

#[test]
fn the_lander_that_landed_the_branch_names_the_check_and_the_job_it_passed_in() {
    let stacks = Stacks::new();
    stacks.the_toolchain_is("1.0");
    let mut lander = stacks.lander_that_reads_the_toolchain();
    stacks.lands_one(&mut lander);
    let full = stacks.last_job();
    let checked = stacks.a_stack_fails_the_quick_check(&mut lander);
    assert_eq!(checked.branch_alone, []);
    assert_eq!(checked.relied_on[0], (full, String::from("full")));
    assert_eq!(checked.from_memory, []);
}

#[test]
fn a_lander_that_knows_no_toolchain_names_the_check_and_the_job_of_the_pass_it_remembers() {
    let stacks = Stacks::new();
    let mut lander = stacks.quick_lander();
    stacks.lands_one(&mut lander);
    let full = stacks.last_job();
    let checked = stacks.a_stack_fails_the_quick_check(&mut lander);
    assert_eq!(checked.branch_alone, []);
    assert_eq!(checked.from_memory[0], (full, String::from("full")));
}

#[test]
fn a_later_failure_of_the_full_check_on_the_branchs_files_ends_the_pass_it_landed_with() {
    type Fails = fn(&Stacks);
    let cases: [(&str, Fails); 3] = [
        ("an owner's session", |stacks| {
            stacks.harness.check_ends(STACK_SUITE, vec![exited(1)]);
            let answer = stacks.an_owner_asks(&stacks.tip(), stack_suite());
            assert_eq!(answer.verdict(), "fail");
        }),
        ("a unit", |stacks| {
            stacks.another_unit_checks(&stacks.tip(), 1);
        }),
        ("a stack lander", |stacks| {
            stacks.an_earlier_lander_gated(&stacks.tip(), 1);
        }),
    ];
    for (case, fails) in cases {
        for restarted in [true, false] {
            let stacks = Stacks::new();
            stacks.the_toolchain_is("1.0");
            let mut lander = stacks.lander_that_reads_the_toolchain();
            stacks.lands_one(&mut lander);
            fails(&stacks);
            if restarted {
                lander = stacks.lander_that_reads_the_toolchain();
            }
            stacks.fails.set(|_| true);
            let blameless = stacks.finishes("two.txt");
            let checked = stacks.round_of_jobs(&mut lander, &stack_suite(), &quick_suite());
            let case = format!("{case}, restarted: {restarted}");
            assert_eq!(checked.branch_alone, [StackGate::Full], "{case}");
            assert_eq!(checked.round.fail_with_the_branch, [blameless], "{case}");
            assert!(checked.round.sent_back.is_empty(), "{case}");
        }
    }
}

#[test]
fn the_landers_own_later_failure_of_the_branch_ends_the_pass_it_landed_with() {
    for knows_the_toolchain in [true, false] {
        let stacks = Stacks::new();
        stacks.the_toolchain_is("1.0");
        let mut lander = if knows_the_toolchain {
            stacks.lander_that_reads_the_toolchain()
        } else {
            stacks.quick_lander()
        };
        stacks.lands_one(&mut lander);
        stacks.fails.set(|_| true);
        let killed = stacks.finishes("two.txt");
        stacks.killed_in_the_full_check.set(Some(killed));
        let checked = stacks.round_of_jobs(&mut lander, &stack_suite(), &quick_suite());
        assert_eq!(checked.branch_alone, [StackGate::Quick, StackGate::Full]);
        let blameless = stacks.finishes("three.txt");
        let checked = stacks.round_of_jobs(&mut lander, &stack_suite(), &quick_suite());
        let case = format!("knows the toolchain: {knows_the_toolchain}");
        assert_eq!(
            checked.branch_alone.last(),
            Some(&StackGate::Full),
            "{case}"
        );
        assert_eq!(checked.round.fail_with_the_branch, [blameless], "{case}");
        assert!(checked.round.sent_back.is_empty(), "{case}");
        assert_eq!(checked.from_memory, [], "{case}");
    }
}

#[test]
fn a_unit_that_passed_since_a_round_with_nothing_to_land_lands_unchecked_and_the_log_names_its_pass()
 {
    let stacks = Stacks::new();
    stacks.the_toolchain_is("1.0");
    let mut lander = stacks.lander_that_reads_the_toolchain();
    assert!(stacks.round_of(&mut lander).did_nothing());
    stacks.a_moment_later();
    let unit = stacks.unit_finishes("one.txt", 0);
    stacks.round_with_passes_counted_by(&mut lander);
    stacks.assert_merged(unit.number);
    assert_eq!(stacks.gates(), 0);
    assert_eq!(*stacks.checked_quickly.borrow(), Vec::<Vec<u64>>::new());
    let checked = stacks.a_stack_fails_the_quick_check(&mut lander);
    assert_eq!(checked.branch_alone, []);
    let relied_on = (unit.job.to_string(), String::from("full"));
    assert_eq!(checked.relied_on[0], relied_on);
}

#[test]
fn a_branch_is_checked_when_its_files_failed_got_no_verdict_or_were_pushed_by_someone_else() {
    type Before = fn(&Stacks);
    let pushed: Before = |stacks| {
        support::push_elsewhere(&stacks.harness.origin, "pushed.txt", "by hand");
    };
    let cases: [(&str, Before); 6] = [
        ("pushed by someone else", pushed),
        ("only an owner's session passed", |stacks| {
            support::push_elsewhere(&stacks.harness.origin, "pushed.txt", "by hand");
            stacks.harness.check_ends(STACK_SUITE, vec![exited(0)]);
            let answer = stacks.an_owner_asks(&stacks.tip(), stack_suite());
            assert_eq!(answer.verdict(), "pass");
        }),
        ("an owner's run failed later", |stacks| {
            support::push_elsewhere(&stacks.harness.origin, "pushed.txt", "by hand");
            stacks.an_earlier_lander_gated(&stacks.tip(), 0);
            stacks.harness.check_ends(STACK_SUITE, vec![exited(1)]);
            let answer = stacks.an_owner_asks(&stacks.tip(), stack_suite());
            assert_eq!(answer.verdict(), "fail");
        }),
        ("no verdict", |stacks| {
            support::push_elsewhere(&stacks.harness.origin, "pushed.txt", "by hand");
            let killed = support::ended(How::OutOfMemory);
            stacks.an_earlier_lander_ran(&quick_suite(), &stacks.tip(), killed);
        }),
        ("the quick check failed later", |stacks| {
            stacks.an_earlier_lander_ran(&quick_suite(), &stacks.tip(), exited(1));
        }),
        ("the full check failed later", |stacks| {
            support::push_elsewhere(&stacks.harness.origin, "pushed.txt", "by hand");
            stacks.an_earlier_lander_gated(&stacks.tip(), 0);
            stacks.an_earlier_lander_gated(&stacks.tip(), 1);
        }),
    ];
    for (case, before) in cases {
        for restarted in [true, false] {
            let stacks = Stacks::new();
            stacks.the_toolchain_is("1.0");
            let mut lander = stacks.lander_that_reads_the_toolchain();
            stacks.lands_one(&mut lander);
            before(&stacks);
            if restarted {
                lander = stacks.lander_that_reads_the_toolchain();
            }
            let checked = stacks.a_stack_fails_the_quick_check(&mut lander);
            let case = format!("{case}, restarted: {restarted}");
            assert_eq!(checked.branch_alone, [StackGate::Quick], "{case}");
            assert_eq!(checked.relied_on, [], "{case}");
        }
    }
}

#[test]
fn an_earlier_pass_of_the_branch_stops_counting_once_the_toolchain_changed() {
    for restarted in [true, false] {
        let stacks = Stacks::new();
        stacks.the_toolchain_is("1.0");
        let mut lander = stacks.lander_that_reads_the_toolchain();
        stacks.lands_one(&mut lander);
        stacks.the_toolchain_is("1.1");
        if restarted {
            lander = stacks.lander_that_reads_the_toolchain();
        }
        let checked = stacks.a_stack_fails_the_quick_check(&mut lander);
        assert_eq!(checked.branch_alone, [StackGate::Quick], "{restarted}");
        assert_eq!(checked.relied_on, [], "{restarted}");
    }
}

#[test]
fn an_earlier_pass_of_the_branch_stops_counting_once_the_checks_commands_changed() {
    let stacks = Stacks::new();
    stacks.the_toolchain_is("1.0");
    stacks.lands_one(&mut stacks.lander_that_reads_the_toolchain());
    let full = run_check("suite", "stricter-suite");
    let quick = run_check("quick", "stricter-quick-suite");
    let mut lander = stacks.lander_that_reads_the_toolchain();
    let checked = stacks.a_stack_fails(&mut lander, &full, &quick);
    assert_eq!(checked.branch_alone, [StackGate::Quick]);
    assert_eq!(checked.relied_on, []);
}

#[test]
fn a_new_lander_checks_the_branch_when_no_command_says_or_none_can_say_which_toolchain_runs() {
    let stacks = Stacks::new();
    stacks.the_toolchain_is("1.0");
    stacks.lands_one(&mut stacks.lander_that_reads_the_toolchain());
    std::fs::remove_file(stacks.harness.dir.path().join(TOOLCHAIN)).unwrap();
    for mut lander in [
        stacks.quick_lander(),
        stacks.lander_that_reads_the_toolchain(),
    ] {
        let asked_for = RefCell::new(Vec::new());
        stacks.finishes(DOES_NOT_COMPILE);
        stacks.finishes("good.txt");
        lander
            .round(&mut |asked: &ToGate<'_>| {
                asked_for
                    .borrow_mut()
                    .push((asked.pull_requests.len(), asked.earlier_passes));
                Ok::<_, lane::Error>(Gated::Failed {
                    why: String::from("exit code 101"),
                    output: String::from(QUICK_CHECK_SAYS),
                    failed_tests: Vec::new(),
                })
            })
            .unwrap();
        let asked_for = asked_for.into_inner();
        assert!(
            asked_for.contains(&(0, EarlierPasses::NotCounted)),
            "{asked_for:?}"
        );
    }
}

#[test]
fn an_earlier_pass_of_the_branch_does_not_show_that_the_check_can_run_now() {
    let stacks = Stacks::new();
    stacks.the_toolchain_is("1.0");
    stacks.lands_one(&mut stacks.lander_that_reads_the_toolchain());
    stacks.finishes("two.txt");
    let mut lander = stacks.lander_that_reads_the_toolchain();
    let mut branch_alone = 0;
    let round = lander
        .round(&mut |asked: &ToGate<'_>| {
            if let Some(passed) = stacks.passed_before(asked) {
                return Ok::<_, lane::Error>(passed);
            }
            branch_alone += usize::from(asked.pull_requests.is_empty());
            Ok(Gated::NoVerdict {
                why: String::from("killed for memory"),
            })
        })
        .unwrap();
    assert_eq!(branch_alone, 1);
    assert_eq!(round.no_verdict.as_deref(), Some("killed for memory"));
    assert!(lander.waits_until().is_some());
}

#[test]
fn a_units_pass_from_before_the_toolchain_changed_lands_nothing_unchecked() {
    let stacks = Stacks::new();
    stacks.the_toolchain_is("1.0");
    let mut lander = stacks.lander_that_reads_the_toolchain();
    stacks.lands_one(&mut lander);
    let checks = stacks.gates();
    let same = stacks.unit_finishes("two.txt", 0);
    stacks.round_with_passes_counted_by(&mut lander);
    stacks.assert_merged(same.number);
    assert_eq!(stacks.gates(), checks);
    let older = stacks.unit_finishes("three.txt", 0);
    stacks.the_toolchain_is("1.1");
    stacks.round_with_passes_counted_by(&mut lander);
    stacks.assert_merged(older.number);
    assert_eq!(stacks.gates(), checks + 1);
}

#[test]
fn repeating_an_old_hand_over_outside_a_unit_restores_the_missing_label_and_lands_it() {
    let stacks = Stacks::new();
    let handed = stacks.opens_outside_any_unit("chat.txt", "text");
    let first = stacks.hands_over(handed).unwrap();
    let label = stacks.gh.pr(handed).join("label");
    std::fs::remove_file(&label).unwrap();
    assert!(stacks.round().did_nothing());
    assert_eq!(stacks.hands_over(handed).unwrap().head, first.head);
    assert_eq!(
        std::fs::read_to_string(label).unwrap().trim(),
        "wf-handed-over"
    );
    assert_eq!(landings(&stacks.round()), [[handed]]);
}

#[test]
fn one_handed_over_from_a_branch_no_unit_made_waits_like_any_other_and_lands_in_their_stack() {
    let stacks = Stacks::new();
    let handed = stacks.opens_outside_any_unit("chat.txt", "text");
    assert!(stacks.round().did_nothing(), "nobody handed it over yet");
    let said = stacks.hands_over(handed).unwrap();
    assert_eq!(said.head, stacks.gh.head_of(handed));
    let of_a_unit = stacks.finishes("unit.txt");
    let round = stacks.round();
    assert_eq!(landings(&round), [[handed, of_a_unit]], "{round:?}");
    assert_eq!(stacks.gates(), 1);
    assert_eq!(stacks.gh.state_of(handed), "MERGED");
    stacks.assert_merged(of_a_unit);
    let again = stacks.hands_over(handed).unwrap_err();
    assert!(again.contains("landed already"), "{again}");
}

#[test]
fn one_handed_over_that_fails_the_check_goes_back_with_the_reason_and_a_way_to_try_again() {
    let stacks = Stacks::new();
    let handed = stacks.opens_outside_any_unit(BAD, "text");
    stacks.hands_over(handed).unwrap();
    let mut lander = stacks.lander();
    assert_eq!(stacks.round_of(&mut lander).sent_back, [handed]);
    stacks.the_one_comment_says(&[GATE_SAYS, "no unit works on it", "hand-over 1"]);
    assert_eq!(stacks.failures_posted(), 1);
    assert!(stacks.round_of(&mut lander).did_nothing());
    let refused = stacks.hands_over(handed).unwrap_err();
    assert!(refused.contains(STACK_LANDER_STATUS), "{refused}");
    stacks.assert_left(handed);
}

#[test]
fn one_handed_over_that_conflicts_with_the_branch_goes_back_and_lands_once_mended() {
    for behind_another in [false, true] {
        let stacks = Stacks::new();
        if behind_another {
            stacks.finishes("first.txt");
        }
        let handed = stacks.opens_outside_any_unit("same.txt", "ours");
        support::push_elsewhere(&stacks.harness.origin, "same.txt", "theirs");
        let said = stacks.hands_over(handed).unwrap();
        let mut lander = stacks.lander();
        let round = stacks.round_of(&mut lander);
        assert_eq!(round.sent_back, [handed], "{round:?}");
        assert!(round.conflicts.is_empty(), "{round:?}");
        assert_eq!(round.landed.len(), usize::from(behind_another));
        stacks.the_one_comment_says(&["conflicts with main", "same.txt", &said.head]);
        assert!(stacks.round_of(&mut lander).did_nothing());
        support::git(&stacks.writer, &["fetch", "-q", "origin"]);
        let merges = ["merge", "-q", "-s", "ours", "-m", "mend", "origin/main"];
        support::git(
            &stacks.writer,
            &["checkout", "-q", "-B", "mend", "origin/chat/same.txt"],
        );
        support::git(&stacks.writer, &merges);
        support::git(
            &stacks.writer,
            &["push", "-q", "origin", "HEAD:chat/same.txt"],
        );
        stacks.hands_over(handed).unwrap();
        let round = stacks.round_of(&mut lander);
        assert_eq!(landings(&round), [[handed]], "{round:?}");
        assert_eq!(stacks.landed_file("same.txt"), "ours");
    }
}

#[test]
fn one_handed_over_that_a_merge_during_the_sorting_conflicts_with_goes_back_once() {
    let stacks = Stacks::new();
    let handed = stacks.opens_outside_any_unit("same.txt", "ours");
    stacks.hands_over(handed).unwrap();
    let broken = stacks.finishes(DOES_NOT_COMPILE);
    let sound = stacks.finishes("sound.txt");
    let round = stacks
        .quick_lander()
        .round(&mut |asked: &ToGate<'_>| {
            let gated = stacks.gate(asked);
            if asked.pull_requests == [handed] {
                support::push_elsewhere(&stacks.harness.origin, "same.txt", "theirs");
            }
            Ok::<_, lane::Error>(gated)
        })
        .unwrap();
    let checked = stacks.checked_quickly.borrow().clone();
    let sorting: [&[u64]; 6] = [
        &[handed, broken, sound],
        &[],
        &[handed],
        &[broken, sound],
        &[broken],
        &[sound],
    ];
    assert_eq!(checked[..sorting.len()], sorting, "{checked:?}");
    assert_eq!(round.sent_back, [handed, broken], "{round:?}");
    assert_eq!(landings(&round), [[sound]], "{round:?}");
    let comments = stacks.comments();
    let of_the_conflict = comments
        .iter()
        .filter(|said| said.contains("conflicts with main"));
    assert_eq!(of_the_conflict.count(), 1, "{comments:?}");
    assert_eq!(stacks.failures_posted(), 2);
    stacks.assert_left(handed);
}

#[test]
fn one_handed_over_that_conflicts_only_with_another_waits_for_that_one() {
    let stacks = Stacks::new();
    stacks.finishes_with("same.txt", "one");
    let handed = stacks.opens_outside_any_unit("same.txt", "two");
    stacks.hands_over(handed).unwrap();
    let mut lander = stacks.lander();
    let round = stacks.round_of(&mut lander);
    assert_eq!(landings(&round), [[1]], "{round:?}");
    assert_eq!(round.conflicts[&handed], ["same.txt"]);
    assert_eq!(stacks.failures_posted(), 0);
    assert_eq!(stacks.round_of(&mut lander).sent_back, [handed]);
}

#[test]
fn one_handed_over_whose_conflict_a_resolver_settles_lands_though_github_says_it_conflicts() {
    let stacks = Stacks::new();
    stacks.starts_a_list();
    let handed = stacks.opens_outside_any_unit(LIST, "first\napple\n");
    support::push_elsewhere(&stacks.harness.origin, LIST, "first\nzebra\n");
    stacks.hands_over(handed).unwrap();
    let round = stacks.round_of(&mut stacks.lander_with(puts_the_base_branchs_line_first));
    assert_eq!(landings(&round), [[handed]], "{round:?}");
    assert_eq!(stacks.landed_file(LIST), "first\nzebra\napple");
}

#[test]
fn a_push_to_one_handed_over_does_not_land_until_it_is_handed_over_again() {
    for during_the_check in [false, true] {
        let stacks = Stacks::new();
        let handed = stacks.opens_outside_any_unit("chat.txt", "text");
        stacks.hands_over(handed).unwrap();
        let pushes = || {
            support::git(&stacks.writer, &["fetch", "-q", "origin"]);
            stacks.pushes("chat/chat.txt", "origin/chat/chat.txt", "more.txt", "text")
        };
        if during_the_check {
            let round = stacks.lander().round(&mut |asked: &ToGate<'_>| {
                pushes();
                Ok::<_, lane::Error>(stacks.gate(asked))
            });
            assert_eq!(landings(&round.unwrap()), [[handed]]);
            assert_eq!(*stacks.gated.borrow(), [stacks.tip()]);
        } else {
            pushes();
        }
        let files = support::git(&stacks.harness.origin, &["ls-tree", "--name-only", "main"]);
        assert!(!files.contains("more.txt"), "{files}");
        assert!(stacks.round().did_nothing());
        stacks.assert_left(handed);
        stacks.hands_over(handed).unwrap();
        assert_eq!(landings(&stacks.round()), [[handed]]);
        assert_eq!(stacks.landed_file("more.txt"), "text");
    }
}

#[test]
fn what_no_stack_lander_may_land_is_refused_and_gets_no_status() {
    let stacks = Stacks::new();
    let cases: [(&str, &str, &str, &str); 8] = [
        ("chat/draft", "draft", "", "it is a draft"),
        ("chat/closed", "state", "CLOSED", "it is closed"),
        ("chat/fork", "fork", "", "its branch is in a fork"),
        ("chat/base", "base", "release", "it merges into release"),
        ("chat/reader", "author", "reader", "may not write"),
        ("chat/stranger", "author", "stranger", "may not write"),
        ("chat/robot", "author", "app/robot", "may not write"),
        ("wf/unit", "author", "keeper", "is a unit's"),
    ];
    std::fs::write(stacks.gh.state.join("permission-reader"), "read").unwrap();
    std::fs::write(stacks.gh.state.join("unknown-stranger"), "").unwrap();
    for (branch, file, holds, why) in cases {
        let (number, _) = stacks.opens(branch, &branch.replace('/', "-"), "text");
        std::fs::write(stacks.gh.pr(number).join(file), holds).unwrap();
        let refused = stacks.hands_over(number).unwrap_err();
        assert!(refused.contains(why), "{branch}: {refused}");
    }
    assert_eq!(stacks.gh.called("api repos/{owner}/{repo}/statuses/"), 0);
    assert!(stacks.round().did_nothing());
}

#[test]
fn work_a_session_started_is_handed_over_and_lands_though_its_branch_is_named_like_a_units() {
    let stacks = Stacks::new();
    let root = &stacks.harness.root;
    let (number, branch) = stacks.a_session_starts("Say it in a chat");
    std::fs::write(root.join("chat.txt"), "text").unwrap();
    support::git(root, &["add", "chat.txt"]);
    support::git(root, &["commit", "-q", "-m", "work"]);
    support::git(root, &["push", "-q", "origin", &branch]);
    assert!(stacks.hands_over(number).unwrap_err().contains("a draft"));
    stacks.gh.run(&["pr", "ready", &number.to_string()]);
    stacks.hands_over(number).unwrap();
    assert_eq!(landings(&stacks.round()), [[number]]);
    assert_eq!(stacks.landed_file("chat.txt"), "text");
}

#[test]
fn a_note_for_the_repair_of_work_a_session_started_is_refused_and_nothing_is_sent_back() {
    let stacks = Stacks::new();
    let (number, _) = stacks.a_session_starts("Say it in a chat");
    let repo = Repo::new(&stacks.harness.root);
    let acting = tracker::Acting::default();
    let gh = stacks.gh.shared();
    let refused = lane::note_for_repair(&gh, &repo, number, "Say it twice.", true, &acting)
        .unwrap()
        .unwrap_err();
    assert!(refused.contains("is no unit's"), "{refused}");
    assert_eq!(stacks.comments(), [""; 0]);
    assert_eq!(stacks.failures_posted(), 0);
}

#[test]
fn a_draft_and_another_pull_request_of_the_same_commit_do_not_land_on_an_earlier_handing_over() {
    let stacks = Stacks::new();
    let handed = stacks.opens_outside_any_unit("chat.txt", "text");
    stacks.hands_over(handed).unwrap();
    std::fs::write(stacks.gh.pr(handed).join("draft"), "").unwrap();
    let same = stacks.gh.opened("chat/chat.txt", "the same commit");
    std::fs::write(stacks.gh.pr(same).join("label"), "wf-handed-over").unwrap();
    let head = stacks.gh.head_of(same);
    assert_eq!(head, stacks.gh.head_of(handed));
    assert!(stacks.round().did_nothing());
    stacks.gh.has_status(&head, HANDED_OVER_STATUS, "success");
    assert!(
        stacks.round().did_nothing(),
        "a status that names no pull request hands none over"
    );
}

#[test]
fn handing_over_says_whether_a_stack_lander_runs_until_it_ends_or_was_not_heard_from() {
    let stacks = Stacks::new();
    let handed = stacks.opens_outside_any_unit("chat.txt", "text");
    let now = Rc::new(Cell::new(jiff::Timestamp::UNIX_EPOCH));
    let reads = now.clone();
    let mut lander = stacks.lander().reads_clock_with(move || reads.get());
    let seen = || {
        let said = stacks.hands_over_at(handed, now.get());
        said.unwrap().stack_lander
    };
    let every = SignedDuration::from_mins(1);
    assert_eq!(seen(), StackLanderSeen::Nowhere);
    lander.say_it_runs(every);
    assert_eq!(seen(), StackLanderSeen::Runs);
    now.set(now.get() + SAID_AGAIN_EVERY);
    lander
        .round(&mut |asked: &ToGate<'_>| {
            for _ in 0..4 {
                (asked.say_it_is_still_checked)();
                assert_eq!(seen(), StackLanderSeen::Runs, "during a long check");
                now.set(now.get() + SAID_AGAIN_EVERY);
            }
            Ok::<_, lane::Error>(Gated::NoVerdict {
                why: String::from("it was killed"),
            })
        })
        .unwrap();
    now.set(now.get() + BEING_CHECKED_FOR + every);
    assert_eq!(seen(), StackLanderSeen::Nowhere, "it was killed long ago");
    lander.say_it_runs(every);
    assert_eq!(seen(), StackLanderSeen::Runs);
    let refs = ["for-each-ref", STACK_LANDER_RUNS_REFS];
    let said = support::git(&stacks.harness.origin, &refs);
    assert_eq!(said.lines().count(), 1, "{said}");
    lander.ends();
    assert_eq!(seen(), StackLanderSeen::Nowhere);
}

#[test]
fn a_merge_by_hand_during_a_check_is_logged_with_the_time_the_check_had_taken() {
    let by_the_owner = |stacks: &Stacks, one: u64| {
        stacks.gh.owner_merges(one, "--merge");
        format!("merge pull request {one}")
    };
    for the_stacked_one in [false, true] {
        let stacks = Stacks::new();
        stacks.finishes("one.txt");
        let (other, _) = stacks.opens("chat/other", "other.txt", "text");
        let now = Rc::new(Cell::new(jiff::Timestamp::UNIX_EPOCH));
        let reads = now.clone();
        let mut lander = stacks.lander().reads_clock_with(move || reads.get());
        let merged = Cell::new(None);
        let (round, capture) = captured(|| {
            lander.round(&mut |asked: &ToGate<'_>| {
                now.set(now.get() + SignedDuration::from_mins(9));
                let one = if the_stacked_one { 1 } else { other };
                merged.set(Some(by_the_owner(&stacks, one)));
                Ok::<_, lane::Error>(stacks.gate(asked))
            })
        });
        assert!(round.unwrap().started_over);
        let named = capture.named("stack_lander.merged_by_hand");
        assert_eq!(named.len(), 1, "{named:?}");
        let subject = merged.take().unwrap();
        assert!(named[0]["merged"].contains(&subject), "{named:?}");
        assert_eq!(named[0]["checked_ms"], (9 * 60 * 1000).to_string());
    }
    let stacks = Stacks::new();
    stacks.finishes("one.txt");
    let (_, capture) = captured(|| stacks.round());
    assert!(capture.named("stack_lander.merged_by_hand").is_empty());
}

#[test]
fn a_gate_that_fails_on_a_full_disk_runs_again_in_the_same_round_and_blames_nobody() {
    for others in [0, 3] {
        let stacks = Stacks::new();
        stacks.finishes_parts(1 + others, None);
        let mut lander = stacks.lander();
        let round = lander
            .round(&mut |asked: &ToGate<'_>| {
                let gated = stacks.gate(asked);
                std::fs::write(asked.tree.join("left-behind"), "half a build").unwrap();
                Ok::<_, lane::Error>(match stacks.gates() {
                    1 => Gated::DiskFull {
                        why: String::from("the disk was full"),
                    },
                    _ => gated,
                })
            })
            .unwrap();
        assert_eq!(round.landed.len(), 1, "{round:?}");
        assert_eq!(round.no_verdict, None);
        assert!(round.without_a_verdict.is_empty(), "{round:?}");
        assert_eq!(stacks.gates(), 2, "the branch is not checked by itself");
        assert_eq!(stacks.failures_posted(), 0);
    }
}

#[test]
fn a_gate_that_fills_the_disk_every_time_is_given_up_without_blame() {
    let stacks = Stacks::new();
    stacks.finishes_parts(2, None);
    let round = stacks
        .lander()
        .round(&mut |asked: &ToGate<'_>| {
            stacks.gate(asked);
            Ok::<_, lane::Error>(Gated::DiskFull {
                why: String::from("the disk was full"),
            })
        })
        .unwrap();
    let why = round.no_verdict.unwrap();
    assert!(
        why.contains("no verdict in 4 tries") && why.ends_with("the disk was full"),
        "{why}"
    );
    assert!(round.sent_back.is_empty());
    assert_eq!(stacks.gates(), 4);
    assert_eq!(stacks.failures_posted(), 0);
}

impl Stacks {
    fn round_with_a_full_disk_while_one_is_sent_back(
        &self,
        lander: &mut StackLander,
        full_at: impl Fn(&ToGate<'_>) -> bool,
        sent_back: u64,
    ) -> (StackRound, Vec<(StackGate, Vec<u64>)>) {
        let mut checked = Vec::new();
        let round = lander
            .round(&mut |asked: &ToGate<'_>| {
                checked.push((asked.check, asked.pull_requests.to_vec()));
                Ok::<_, lane::Error>(if full_at(asked) {
                    self.sends_back(sent_back);
                    Gated::DiskFull {
                        why: String::from("the disk was full"),
                    }
                } else {
                    self.gate(asked)
                })
            })
            .unwrap();
        assert_eq!(round.no_verdict, None);
        assert!(round.without_a_verdict.is_empty(), "{round:?}");
        assert!(round.sent_back.is_empty(), "{round:?}");
        assert!(self.comments().is_empty());
        (round, checked)
    }
}

#[test]
fn one_sent_back_while_the_disk_fills_is_not_in_the_check_that_runs_again() {
    for full_at in [StackGate::Quick, StackGate::Full] {
        let stacks = Stacks::new();
        stacks.finishes_parts(2, None);
        let (round, checked) = stacks.round_with_a_full_disk_while_one_is_sent_back(
            &mut stacks.quick_lander(),
            |asked| asked.check == full_at && asked.pull_requests == [1, 2],
            1,
        );
        let both = match full_at {
            StackGate::Full => vec![StackGate::Quick, StackGate::Full],
            _ => vec![StackGate::Quick],
        };
        let mut expected: Vec<_> = both.into_iter().map(|by| (by, vec![1, 2])).collect();
        expected.extend([(StackGate::Quick, vec![2]), (StackGate::Full, vec![2])]);
        assert_eq!(checked, expected);
        assert_eq!(landings(&round), [[2]], "{round:?}");
    }
}

#[test]
fn one_alone_sent_back_while_the_disk_fills_is_not_checked_again() {
    let stacks = Stacks::new();
    stacks.finishes_parts(1, None);
    let (round, checked) =
        stacks.round_with_a_full_disk_while_one_is_sent_back(&mut stacks.lander(), |_| true, 1);
    assert_eq!(checked, [(StackGate::Full, vec![1])]);
    assert!(round.did_nothing(), "{round:?}");
}

#[test]
fn one_sent_back_while_the_disk_fills_in_the_sort_leaves_the_rest_of_its_half_together() {
    let stacks = Stacks::new();
    stacks.finishes_parts(6, None);
    stacks
        .fails_quickly
        .set(|tree| (1..=6).all(|number| tree.join(format!("part-{number}.txt")).exists()));
    let (round, checked) = stacks.round_with_a_full_disk_while_one_is_sent_back(
        &mut stacks.quick_lander(),
        |asked| asked.pull_requests == [1, 2, 3],
        1,
    );
    let on: Vec<Vec<u64>> = checked.into_iter().map(|(_, on)| on).collect();
    let all: Vec<u64> = (1..=6).collect();
    assert_eq!(
        on,
        [
            all,
            vec![],
            vec![1, 2, 3],
            vec![2, 3],
            vec![2, 3, 4, 5, 6],
            vec![2, 3, 4, 5, 6]
        ]
    );
    assert_eq!(landings(&round), [[2, 3, 4, 5, 6]], "{round:?}");
}

#[test]
fn one_sent_back_while_the_disk_fills_in_the_named_tests_leaves_the_rest_whole() {
    let stacks = Stacks::that_name_the_failed_test();
    stacks.finishes_parts(4, Some(1));
    let (round, checked) = stacks.round_with_a_full_disk_while_one_is_sent_back(
        &mut stacks.lander_that_sorts_by_tests(),
        |asked| asked.check == StackGate::NamedTests,
        1,
    );
    assert_eq!(
        checked,
        [
            (StackGate::Quick, vec![1, 2, 3, 4]),
            (StackGate::Full, vec![1, 2, 3, 4]),
            (StackGate::NamedTests, vec![1, 2, 3, 4]),
            (StackGate::Quick, vec![2, 3, 4]),
            (StackGate::Full, vec![2, 3, 4]),
        ]
    );
    assert_eq!(landings(&round), [[2, 3, 4]], "{round:?}");
}

impl Stacks {
    fn that_name_the_failed_test() -> Stacks {
        let stacks = Stacks::new();
        stacks.names_the_failed_test.set(true);
        stacks
    }

    fn lander_that_sorts_by_tests(&self) -> StackLander {
        self.quick_lander().sorts_by_named_tests(true)
    }

    fn runs_of_the_named_test(&self) -> usize {
        self.ran_the_named_test_on.borrow().len()
    }
}

#[test]
fn one_of_four_that_breaks_a_test_is_found_by_that_test_and_the_three_land_after_one_more_check() {
    for bad in 1..=4 {
        let stacks = Stacks::that_name_the_failed_test();
        stacks.finishes_parts(4, Some(bad));
        let mut lander = stacks.lander_that_sorts_by_tests();
        let (round, capture) = captured(|| stacks.round_of(&mut lander));
        assert_eq!(round.sent_back, [bad], "{round:?}");
        let others: Vec<u64> = (1..=4).filter(|number| *number != bad).collect();
        assert_eq!(landings(&round), [others.as_slice()], "{bad} is bad");
        assert_eq!(stacks.gates(), 2, "one failed and one passed");
        assert_eq!(stacks.gated.borrow().last(), Some(&stacks.tip()));
        let ran_on = stacks.ran_the_named_test_on.borrow();
        assert_eq!(ran_on[..2], [vec![1, 2, 3, 4], vec![]], "{ran_on:?}");
        stacks.the_one_comment_says(&[GATE_SAYS, "exit code 101"]);
        let sorted = capture.named("stack_lander.sorted_by_named_tests");
        assert_eq!(sorted.len(), 1, "{sorted:?}");
        assert!(stacks.round_of(&mut lander).did_nothing());
    }
}

#[test]
fn of_two_that_break_a_test_only_together_one_is_left_out_while_the_others_land() {
    let stacks = Stacks::that_name_the_failed_test();
    stacks.fails.set(holds_one_and_four);
    let files = ["one.txt", "two.txt", "three.txt", "four.txt"];
    let [one, two, three, four] = files.map(|file| stacks.finishes(file));
    let round = stacks.round_of(&mut stacks.lander_that_sorts_by_tests());
    assert_eq!(landings(&round), [[one, two, three]], "{round:?}");
    assert_eq!(round.sent_back, [four], "{round:?}");
    stacks.the_one_comment_says(&[GATE_SAYS]);
}

#[test]
fn a_test_that_fails_once_and_then_passes_leaves_nobody_out() {
    let stacks = Stacks::that_name_the_failed_test();
    stacks.flaky_gates.set(&[1]);
    stacks.finishes_parts(4, None);
    let mut lander = stacks.lander_that_sorts_by_tests();
    let (round, capture) = captured(|| stacks.round_of(&mut lander));
    assert_eq!(landings(&round), [[1, 2, 3, 4]], "{round:?}");
    assert_eq!((stacks.gates(), stacks.runs_of_the_named_test()), (2, 1));
    assert_eq!(stacks.failures_posted(), 0);
    let said = capture.named("stack_lander.tests_fail_only_sometimes");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(format!("{said:?}").contains(FAILED_TEST), "{said:?}");
}

#[test]
fn a_group_whose_test_fails_sometimes_is_checked_whole_only_once_more_before_it_is_halved() {
    let stacks = Stacks::that_name_the_failed_test();
    stacks.flaky_gates.set(&[1, 2]);
    stacks.finishes_parts(4, None);
    let round = stacks.round_of(&mut stacks.lander_that_sorts_by_tests());
    assert_eq!(landings(&round), [&[1, 2][..], &[3], &[4]], "{round:?}");
    assert_eq!(
        stacks.gates(),
        5,
        "3 and 4 on what landed are the files that failed twice"
    );
    assert_eq!(stacks.failures_posted(), 0);
}

#[test]
fn a_failed_check_that_names_no_test_or_that_no_command_runs_again_is_halved() {
    for (names, runs_them) in [(false, true), (true, false)] {
        let stacks = Stacks::new();
        stacks.names_the_failed_test.set(names);
        stacks.finishes_parts(4, Some(3));
        let mut lander = stacks.quick_lander().sorts_by_named_tests(runs_them);
        let round = stacks.round_of(&mut lander);
        assert_eq!(landings(&round), [&[1, 2][..], &[4]], "{round:?}");
        assert_eq!(round.sent_back, [3]);
        assert_eq!(stacks.runs_of_the_named_test(), 0);
    }
}

#[test]
fn a_test_the_branch_fails_by_itself_sends_nothing_back() {
    let stacks = Stacks::that_name_the_failed_test();
    stacks.fails.set(|_| true);
    stacks.finishes("one.txt");
    stacks.finishes("two.txt");
    let round = stacks.round_of(&mut stacks.lander_that_sorts_by_tests());
    assert_eq!(round.fail_with_the_branch, [1, 2], "{round:?}");
    assert_eq!(stacks.failures_posted(), 0);
}

#[test]
fn a_group_whose_named_tests_give_no_verdict_is_halved() {
    let stacks = Stacks::that_name_the_failed_test();
    stacks.finishes_parts(4, Some(3));
    let mut lander = stacks.lander_that_sorts_by_tests();
    let named = |asked: &ToGate<'_>| asked.check == StackGate::NamedTests;
    let round = stacks.round_without_a_verdict_when(&mut lander, named);
    assert_eq!(landings(&round), [&[1, 2][..], &[4]], "{round:?}");
    assert_eq!(round.sent_back, [3]);
    assert_eq!(lander.waits_until(), None);
}

#[test]
fn the_part_that_passes_the_named_test_gets_its_full_check_before_the_rest_is_judged_alone() {
    for bad in 1..=4 {
        let stacks = Stacks::that_name_the_failed_test();
        stacks.finishes_parts(4, Some(bad));
        let mut checked = Vec::new();
        let round = stacks
            .lander_that_sorts_by_tests()
            .round(&mut |asked: &ToGate<'_>| {
                checked.push((asked.check, asked.pull_requests.to_vec()));
                Ok::<_, lane::Error>(stacks.gate(asked))
            })
            .unwrap();
        assert_eq!(round.sent_back, [bad], "{round:?}");
        let others: Vec<u64> = (1..=4).filter(|number| *number != bad).collect();
        assert_eq!(landings(&round), [others.as_slice()], "{bad} is bad");
        let all = vec![1, 2, 3, 4];
        assert_eq!(
            checked[..2],
            [(StackGate::Quick, all.clone()), (StackGate::Full, all)]
        );
        let after = checked.split_off(2);
        let full = (StackGate::Full, others);
        let at = after.iter().position(|one| *one == full).unwrap();
        let (sorting, judging) = (&after[..at], &after[at + 1..]);
        let by_the_test = |(check, _): &(StackGate, _)| *check == StackGate::NamedTests;
        assert!(sorting.iter().all(by_the_test), "{after:?}");
        let alone = (StackGate::NamedTests, vec![bad]);
        assert_eq!(judging, [alone.clone(), alone], "{after:?}");
    }
}

fn holds_two_without_one(tree: &Path) -> bool {
    tree.join("two.txt").exists() && !tree.join(BAD).exists()
}

#[test]
fn a_part_that_does_not_build_lands_nothing_whether_or_not_the_named_test_needs_what_is_broken() {
    for the_test_needs_it in [true, false] {
        let stacks = Stacks::that_name_the_failed_test();
        stacks.fails_quickly.set(holds_two_without_one);
        let files = [BAD, "two.txt", "three.txt", "four.txt"];
        let [bad, broken, three, four] = files.map(|file| stacks.finishes(file));
        let mut fully_checked = Vec::new();
        let round = stacks
            .lander_that_sorts_by_tests()
            .round(&mut |asked: &ToGate<'_>| {
                if asked.check == StackGate::Full {
                    fully_checked.push(asked.pull_requests.to_vec());
                }
                let gated = stacks.gate(asked);
                let builds = !the_test_needs_it && !holds_bad(asked.tree);
                Ok::<_, lane::Error>(if asked.check == StackGate::NamedTests && builds {
                    Gated::Passed { job: JobId(1) }
                } else {
                    gated
                })
            })
            .unwrap();
        let mut sent_back = round.sent_back.clone();
        sent_back.sort_unstable();
        assert_eq!(sent_back, [bad, broken], "{round:?}");
        assert_eq!(landings(&round).concat(), [three, four], "{round:?}");
        if the_test_needs_it {
            assert_eq!(fully_checked, [vec![1, 2, 3, 4], vec![three, four]]);
        }
        assert_eq!(stacks.gated.borrow().last(), Some(&stacks.tip()));
    }
}

#[test]
fn one_left_out_by_a_test_before_the_branch_moved_is_judged_by_that_test_in_the_next_round() {
    let stacks = Stacks::that_name_the_failed_test();
    stacks.finishes_parts(3, Some(3));
    stacks.the_toolchain_is("1.0");
    let mut lander = stacks
        .lander_that_reads_the_toolchain()
        .sorts_by_named_tests(true);
    let round = lander
        .round(&mut |asked: &ToGate<'_>| {
            if asked.check == StackGate::Full && asked.pull_requests == [1, 2] {
                support::push_elsewhere(&stacks.harness.origin, "pushed.txt", "by hand");
            }
            Ok::<_, lane::Error>(stacks.gate(asked))
        })
        .unwrap();
    assert!(
        round.started_over && round.landed.is_empty() && round.sent_back.is_empty(),
        "{round:?}"
    );
    assert_eq!((stacks.gates(), stacks.failures_posted()), (2, 0));
    let sent_back_before_a_full_check = RefCell::new(Vec::new());
    let round = lander
        .round(&mut |asked: &ToGate<'_>| {
            if asked.check == StackGate::Full {
                let sent_back = stacks.failures_posted();
                sent_back_before_a_full_check.borrow_mut().push(sent_back);
            }
            Ok::<_, lane::Error>(stacks.gate(asked))
        })
        .unwrap();
    assert_eq!(landings(&round), [[1, 2]], "{round:?}");
    assert_eq!(round.sent_back, [3], "{round:?}");
    assert_eq!(*sent_back_before_a_full_check.borrow(), [0]);
    assert_eq!(stacks.gates(), 3, "no full check ran on the one left out");
}

impl Stacks {
    fn runs_of_the_named_test_alone_on(&self, number: u64) -> usize {
        let ran_on = self.ran_the_named_test_on.borrow();
        ran_on.iter().filter(|on| **on == [number]).count()
    }

    fn moves_main_without_changing_a_file(&self) {
        support::git(&self.writer, &["checkout", "-q", "main"]);
        let commit = ["commit", "-q", "--allow-empty", "-m", "moves no file"];
        support::git(&self.writer, &commit);
        support::git(&self.writer, &["push", "-q", "origin", "main"]);
    }
}

fn holds_one_or_two(tree: &Path) -> bool {
    tree.join("one.txt").exists() || tree.join("two.txt").exists()
}

#[test]
fn a_failure_the_sort_saw_on_one_alone_is_the_first_of_the_two_that_send_it_back() {
    let stacks = Stacks::that_name_the_failed_test();
    stacks.fails.set(holds_one_or_two);
    let both = ["one.txt", "two.txt"].map(|file| stacks.finishes(file));
    let round = stacks.round_of(&mut stacks.lander_that_sorts_by_tests());
    assert_eq!(round.sent_back, both, "{round:?}");
    for number in both {
        assert_eq!(stacks.runs_of_the_named_test_alone_on(number), 2);
    }
    assert_eq!(stacks.gates(), 1, "no part passed");
}

#[test]
fn a_quick_failure_the_sort_saw_on_one_alone_is_the_first_of_the_two_that_send_it_back() {
    for broken in 1..=4 {
        let stacks = Stacks::new();
        stacks.finishes_as_number(broken, DOES_NOT_COMPILE, 4);
        let round = stacks.round_of(&mut stacks.quick_lander());
        assert_eq!(round.sent_back, [broken], "{round:?}");
        let checked = stacks.checked_quickly.borrow();
        let alone = checked.iter().filter(|on| **on == [broken]);
        assert_eq!(alone.count(), 2, "{broken} is broken: {checked:?}");
    }
}

#[test]
fn a_failure_the_sort_saw_before_the_branch_or_the_toolchain_changed_is_not_counted() {
    let changes: [fn(&Stacks); 2] = [Stacks::moves_main_without_changing_a_file, |stacks| {
        stacks.the_toolchain_is("2.0");
    }];
    for changes in changes {
        let stacks = Stacks::that_name_the_failed_test();
        stacks.fails.set(holds_one_or_two);
        let both = ["one.txt", "two.txt"].map(|file| stacks.finishes(file));
        stacks.the_toolchain_is("1.0");
        let mut lander = stacks
            .lander_that_reads_the_toolchain()
            .sorts_by_named_tests(true);
        let changed = Cell::new(false);
        let round = lander
            .round(&mut |asked: &ToGate<'_>| {
                let gated = stacks.gate(asked);
                let alone = asked.check == StackGate::NamedTests && asked.pull_requests == [1];
                if alone && !changed.replace(true) {
                    changes(&stacks);
                }
                Ok::<_, lane::Error>(gated)
            })
            .unwrap();
        assert_eq!(round.sent_back, both, "{round:?}");
        assert_eq!(stacks.runs_of_the_named_test_alone_on(1), 3);
    }
}

#[test]
fn those_that_passed_a_sort_land_before_one_handed_in_during_it_which_the_next_round_takes() {
    for by_tests in [true, false] {
        let stacks = Stacks::that_name_the_failed_test();
        let bad = if by_tests { BAD } else { DOES_NOT_COMPILE };
        stacks.finishes_as_number(1, bad, 4);
        let mut lander = stacks.lander_that_sorts_by_tests();
        let late = Cell::new(None);
        let mut checked = Vec::new();
        let round = lander
            .round(&mut |asked: &ToGate<'_>| {
                if asked.pull_requests.len() == 1 && late.get().is_none() {
                    late.set(Some(stacks.finishes("late.txt")));
                }
                checked.push((asked.check, asked.pull_requests.to_vec()));
                Ok::<_, lane::Error>(stacks.gate(asked))
            })
            .unwrap();
        assert_eq!(late.get(), Some(5), "{checked:?}");
        assert_eq!(round.sent_back, [1], "{round:?}");
        assert_eq!(landings(&round), [[2, 3, 4]], "{round:?}");
        assert!(
            checked.contains(&(StackGate::Full, vec![2, 3, 4])),
            "{checked:?}"
        );
        assert!(
            checked.iter().all(|(_, on)| !on.contains(&5)),
            "{checked:?}"
        );
        assert!(round.look_again_now());
        let round = stacks.round_of(&mut lander);
        assert_eq!(landings(&round), [[5]], "{round:?}");
    }
}

impl Stacks {
    fn round_and_its_checks(&self, lander: &mut StackLander) -> (StackRound, Vec<StackGate>) {
        let mut checks = Vec::new();
        let round = lander
            .round(&mut |asked: &ToGate<'_>| {
                if asked.check != StackGate::Quick {
                    checks.push(asked.check);
                }
                let mut gated = self.gate(asked);
                if asked.check == StackGate::NamedTests
                    && let Gated::Failed { output, .. } = &mut gated
                {
                    *output = String::from("only what the named tests print");
                }
                std::fs::write(asked.tree.join("left-by-a-check.txt"), "left").unwrap();
                Ok::<_, lane::Error>(gated)
            })
            .unwrap();
        (round, checks)
    }
}

const FULL_ON_IT_AND_THE_BRANCH: [StackGate; 2] = [StackGate::Full, StackGate::Full];

#[test]
fn one_that_failed_alone_goes_back_with_what_the_full_check_said_once_its_named_test_fails_again() {
    let stacks = Stacks::that_name_the_failed_test();
    stacks.finishes(BAD);
    let mut lander = stacks.lander_that_sorts_by_tests();
    let (round, checks) = stacks.round_and_its_checks(&mut lander);
    assert_eq!(round.sent_back, [1], "{round:?}");
    assert_eq!(checks[..2], FULL_ON_IT_AND_THE_BRANCH);
    assert_eq!(checks[2..], [StackGate::NamedTests]);
    assert_eq!(*stacks.ran_the_named_test_on.borrow(), [[1]]);
    stacks.the_one_comment_says(&[GATE_SAYS, "exit code 101"]);
    assert!(stacks.round_of(&mut lander).did_nothing());
}

#[test]
fn one_that_failed_alone_lands_only_on_a_full_check_when_its_named_test_passes_this_time() {
    let stacks = Stacks::that_name_the_failed_test();
    stacks.flaky_gates.set(&[1]);
    stacks.finishes("one.txt");
    let mut lander = stacks.lander_that_sorts_by_tests();
    let ((round, checks), capture) = captured(|| stacks.round_and_its_checks(&mut lander));
    assert_eq!(landings(&round), [[1]], "{round:?}");
    assert_eq!(checks[..2], FULL_ON_IT_AND_THE_BRANCH);
    assert_eq!(checks[2..], [StackGate::NamedTests, StackGate::Full]);
    assert_eq!(stacks.failures_posted(), 0);
    let said = capture.named("stack_lander.tests_fail_only_sometimes");
    assert_eq!(said.len(), 1, "{said:?}");
}

#[test]
fn one_that_failed_alone_goes_back_when_its_named_test_passes_and_the_full_check_fails_again() {
    let stacks = Stacks::that_name_the_failed_test();
    stacks.flaky_gates.set(&[1, 3]);
    stacks.finishes("one.txt");
    let mut lander = stacks.lander_that_sorts_by_tests();
    let (round, checks) = stacks.round_and_its_checks(&mut lander);
    assert_eq!(round.sent_back, [1], "{round:?}");
    assert_eq!(checks[2..], [StackGate::NamedTests, StackGate::Full]);
}

#[test]
fn one_that_failed_alone_without_a_named_test_or_a_way_to_run_it_gets_the_full_check_again() {
    for (names, runs_them) in [(false, true), (true, false)] {
        let stacks = Stacks::new();
        stacks.names_the_failed_test.set(names);
        stacks.finishes(BAD);
        let mut lander = stacks.quick_lander().sorts_by_named_tests(runs_them);
        let (round, checks) = stacks.round_and_its_checks(&mut lander);
        assert_eq!(round.sent_back, [1], "{round:?}");
        assert_eq!(checks, [StackGate::Full; 3]);
    }
}

#[test]
fn one_whose_named_test_gives_no_verdict_alone_gets_the_full_check_again() {
    let stacks = Stacks::that_name_the_failed_test();
    stacks.finishes(BAD);
    let mut lander = stacks.lander_that_sorts_by_tests();
    let named = |asked: &ToGate<'_>| asked.check == StackGate::NamedTests;
    let round = stacks.round_without_a_verdict_when(&mut lander, named);
    assert_eq!(round.sent_back, [1], "{round:?}");
    assert_eq!(stacks.gates(), 3);
    stacks.the_one_comment_says(&[GATE_SAYS]);
}

#[test]
fn one_whose_named_test_is_stopped_is_judged_in_the_next_round() {
    let stacks = Stacks::that_name_the_failed_test();
    stacks.finishes(BAD);
    let mut lander = stacks.lander_that_sorts_by_tests();
    let round = lander
        .round(&mut |asked: &ToGate<'_>| {
            Ok::<_, lane::Error>(if asked.check == StackGate::NamedTests {
                Gated::Stopped {
                    why: String::from("interrupted"),
                }
            } else {
                stacks.gate(asked)
            })
        })
        .unwrap();
    assert_eq!(round.no_verdict.as_deref(), Some("interrupted"));
    assert_eq!(stacks.failures_posted(), 0);
    let round = stacks.round_of(&mut lander);
    assert_eq!(round.sent_back, [1], "{round:?}");
}
