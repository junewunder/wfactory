#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use jiff::{SignedDuration, Timestamp};
use jobs::JobId;
use lane::{
    A_SETTLING_IS_WAITED_FOR, BEING_CHECKED_REFS, Clock, ConflictSettler, Conflicts, Error,
    FAILED_LOOKS_BORNE, Gated, KEPT_STILL_AT_MOST, KEPT_STILL_DIR, LEFT_TO_ITS_LANE,
    MOST_TRIES_AT_A_CONFLICT, Repo, Resolver, SETTLES_CONFLICTS, SOLVED_CONFLICTS_DIR, Settling,
    StackGate, StackLander, StackRound, ToGate, ToSettle, Turn,
};
use support::fake_gh::{FakeGh, fork_opens_from};
use support::{Harness, captured};
use test_services::MadeOnce;

const GATE: &str = "gate/passes";
const LIST: &str = "list.txt";
const LISTING: &str = "listing.txt";
const IN_THE_WAY_OF_WHAT_IT_SAYS: &str = ".git/refs/wf";

fn writes_the_listing() -> Resolver {
    let script = "git ls-files -- 'part-*' > listing.txt && touch left-by-the-writer.txt";
    Resolver::writes_again("listing", LISTING, "sh", ["-c", script])
}

struct Queue {
    harness: Harness,
    gh: FakeGh,
    conflicts: Conflicts,
    checked: RefCell<Vec<String>>,
}

fn keeps_both(asked: &ToSettle<'_>) -> Settling {
    for file in asked.conflicted {
        let merged = std::fs::read_to_string(asked.tree.join(file)).unwrap();
        let kept: Vec<&str> = merged
            .lines()
            .filter(|line| {
                !["<<<<<<<", "=======", ">>>>>>>", "|||||||"]
                    .iter()
                    .any(|mark| line.starts_with(mark))
            })
            .collect();
        std::fs::write(asked.tree.join(file), kept.join("\n") + "\n").unwrap();
        support::git(asked.tree, &["add", file]);
    }
    Settling::BothSidesKept
}

impl Queue {
    fn new() -> Queue {
        static MADE: MadeOnce = MadeOnce::new();
        Queue::copied_from(&MADE, || {
            let queue = Queue::with_no_list();
            support::push_elsewhere(&queue.harness.origin, LIST, "first\n");
            queue
        })
    }

    fn copied_from(made: &MadeOnce, make: impl FnOnce() -> Queue) -> Queue {
        let queue = Queue::with_no_list();
        let folder_of = |queue: &Queue| queue.harness.origin.parent().unwrap().to_owned();
        made.put_in(&folder_of(&queue), |kept| {
            let made = make();
            let of_the_lander = [KEPT_STILL_DIR, SOLVED_CONFLICTS_DIR];
            let of_the_lander = of_the_lander.map(|name| made.harness.state_dir.join(name));
            let of_the_lander = of_the_lander.into_iter().filter(|folder| folder.exists());
            let on_github = [made.harness.origin.clone(), made.gh.state.clone()];
            for whole in on_github.into_iter().chain(of_the_lander) {
                let to = kept.join(whole.strip_prefix(folder_of(&made)).unwrap());
                std::fs::create_dir_all(to.parent().unwrap()).unwrap();
                std::fs::rename(whole, to).unwrap();
            }
        })
        .unwrap();
        queue
    }

    fn with_no_list() -> Queue {
        let harness = Harness::new();
        let gh = FakeGh::new(&harness);
        gh.notices_pushed_merges();
        let main = harness.root.join(".git/refs/heads/main");
        std::fs::copy(main, harness.root.join(IN_THE_WAY_OF_WHAT_IT_SAYS)).unwrap();
        Queue {
            harness,
            gh,
            conflicts: Conflicts::new(),
            checked: RefCell::default(),
        }
    }

    fn lets_the_lander_say_what_it_does(&self) {
        std::fs::remove_file(self.harness.root.join(IN_THE_WAY_OF_WHAT_IT_SAYS)).unwrap();
    }

    fn finishes(&self, name: &str, file: &str, content: &str) -> (u64, String) {
        self.finishes_from(&support::remote_head(&self.harness), name, file, content)
    }

    fn finishes_from(&self, from: &str, name: &str, file: &str, text: &str) -> (u64, String) {
        let branch = format!("wf/{name}");
        let head = support::commits_straight_to(&self.harness.origin, &branch, from, file, text);
        self.gh.has_status(&head, GATE, "success");
        (self.gh.opened(&branch, name), head)
    }

    fn adds(&self, line: &str) -> (u64, String) {
        self.finishes(line, LIST, &format!("first\n{line}\n"))
    }

    fn where_two_conflicts_with_the_branch() -> (Queue, String) {
        static MADE: MadeOnce = MadeOnce::new();
        let queue = Queue::copied_from(&MADE, || {
            let queue = Queue::new();
            queue.adds("two");
            support::push_elsewhere(&queue.harness.origin, LIST, "first\none\n");
            queue
        });
        let two = queue.gh.head_of(1);
        (queue, two)
    }

    fn plain_lander(&self) -> StackLander {
        StackLander::new(
            self.gh.shared(),
            Repo::new(&self.harness.root),
            &self.harness.state_dir,
            GATE,
        )
    }

    fn lander(&self) -> StackLander {
        self.plain_lander()
            .takes_settled_conflicts_from(self.conflicts.clone())
    }

    fn settler(&self) -> ConflictSettler {
        ConflictSettler::new(self.plain_lander(), self.conflicts.clone())
    }

    fn reusing_settler(&self) -> ConflictSettler {
        self.settler().reuses_solutions()
    }

    fn solutions_kept_for(&self, pull_request: u64) -> bool {
        let kept = self.harness.state_dir.join(SOLVED_CONFLICTS_DIR);
        kept.join(format!("main/{pull_request}.json")).exists()
    }

    fn round(&self, lander: &mut StackLander, during: &mut dyn FnMut()) -> StackRound {
        lander
            .round(&mut |asked: &ToGate<'_>| {
                during();
                self.checked.borrow_mut().push(asked.commit.to_owned());
                Ok::<_, Error>(Gated::Passed { job: JobId(1) })
            })
            .unwrap()
    }

    fn file(&self, name: &str) -> String {
        support::git(&self.harness.origin, &["show", &format!("main:{name}")])
    }

    fn said(&self) -> Vec<String> {
        assert!(
            !self.harness.root.join(IN_THE_WAY_OF_WHAT_IT_SAYS).is_file(),
            "no lander of this queue can say a thing: begin with lets_the_lander_say_what_it_does"
        );
        let refs = format!("{BEING_CHECKED_REFS}main/");
        let listed = support::git(
            &self.harness.origin,
            &["for-each-ref", "--format=%(refname)", &refs],
        );
        listed.lines().map(|name| name.replace(&refs, "")).collect()
    }

    fn says(&self, start: &str) -> bool {
        self.said().iter().any(|said| said.starts_with(start))
    }

    fn says_it_settles(&self) -> bool {
        self.says(SETTLES_CONFLICTS)
    }

    fn says_it_leaves(&self, head: &str) -> bool {
        self.said().contains(&format!("{LEFT_TO_ITS_LANE}/{head}"))
    }

    fn landed(&self) -> Vec<u64> {
        let merged = |number: &u64| self.gh.state_of(*number) == "MERGED";
        self.gh.pull_requests().into_iter().filter(merged).collect()
    }
}

type Settles = fn(&ToSettle<'_>) -> Settling;

fn turn(settler: &mut ConflictSettler, by: Settles) -> Turn {
    settler
        .turn(&mut |asked: &ToSettle<'_>| Ok::<_, Error>(by(asked)))
        .unwrap()
}

#[test]
fn conflicts_settled_while_a_stack_is_checked_land_together_in_the_next_round() {
    let queue = Queue::new();
    queue.lets_the_lander_say_what_it_does();
    queue.adds("one");
    let (_, two) = queue.adds("two");
    queue.adds("three");
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    let mut turns = Vec::new();
    let round = lander
        .round(&mut |asked: &ToGate<'_>| {
            turns.extend((0..3).map(|_| turn(&mut settler, keeps_both)));
            assert!(!queue.says(&two), "{:?}", queue.said());
            (asked.say_it_is_still_checked)();
            assert!(queue.says(&two), "{:?}", queue.said());
            Ok::<_, Error>(Gated::Passed { job: JobId(1) })
        })
        .unwrap();
    assert_eq!(round.landed[0].pull_requests, [1]);
    assert_eq!(
        turns,
        [
            Turn::Settled { pull_request: 2 },
            Turn::Settled { pull_request: 3 },
            Turn::NothingToSettle
        ]
    );
    assert!(queue.says(&two), "{:?}", queue.said());
    assert!(queue.says_it_settles());
    let round = queue.round(&mut lander, &mut || {});
    assert_eq!(round.landed[0].pull_requests, [2, 3]);
    let mut lines: Vec<String> = queue.file(LIST).lines().map(String::from).collect();
    lines.sort();
    assert_eq!(lines, ["first", "one", "three", "two"]);
    assert_eq!(
        *queue.checked.borrow().last().unwrap(),
        support::remote_head(&queue.harness)
    );
    assert_eq!(queue.gh.head_of(2), two, "its branch was not pushed to");
}

impl Queue {
    fn one_that_missed_a_stack(&self, settler: &mut ConflictSettler) -> u64 {
        let missed = Turn::Settled { pull_request: 1 };
        assert_eq!(turn(settler, keeps_both), missed);
        support::push_elsewhere(&self.harness.origin, LIST, "all else\n");
        1
    }

    fn finishes_beside(&self, name: &str) -> u64 {
        self.finishes(name, &format!("{name}.txt"), name).0
    }

    fn while_it_settles(&self, settler: &mut ConflictSettler, lands: &mut dyn FnMut()) {
        let ended = settler.turn(&mut |_: &ToSettle<'_>| {
            lands();
            let why = String::from("cut off");
            Ok::<_, Error>(Settling::Interrupted { why })
        });
        assert!(matches!(ended, Ok(Turn::Interrupted { .. })), "{ended:?}");
    }
}

fn settles_when_told(
    mut settler: ConflictSettler,
    began: &Sender<()>,
    ends: &Receiver<()>,
) -> (Turn, Turn) {
    let settled = settler
        .turn(&mut |asked: &ToSettle<'_>| {
            began.send(()).unwrap();
            ends.recv().unwrap();
            Ok::<_, Error>(keeps_both(asked))
        })
        .unwrap();
    (settled, turn(&mut settler, |_| panic!("settled again")))
}

#[test]
fn one_that_missed_a_stack_is_waited_for_and_goes_first_though_its_settling_ends_after_the_landing()
{
    let (queue, _) = Queue::where_two_conflicts_with_the_branch();
    let missed = queue.one_that_missed_a_stack(&mut queue.settler());
    let under = queue.finishes_beside("under");
    let mut lander = queue.lander();
    let (began, begins) = channel();
    let (end, ends) = channel();
    let (gh, conflicts) = (queue.gh.shared(), queue.conflicts.clone());
    let (root, state_dir) = (&queue.harness.root, &queue.harness.state_dir);
    std::thread::scope(|scope| {
        let mut settles = None;
        let mut ends = Some((gh, conflicts, began, ends));
        let round = queue.round(&mut lander, &mut || {
            let (gh, conflicts, began, ends) = ends.take().unwrap();
            settles = Some(scope.spawn(move || {
                let plain = StackLander::new(gh, Repo::new(root), state_dir, GATE);
                settles_when_told(ConflictSettler::new(plain, conflicts), &began, &ends)
            }));
            begins.recv().unwrap();
        });
        assert_eq!(round.landed[0].pull_requests, [under]);
        let beside = queue.finishes_beside("beside");
        let round = queue.round(&mut lander, &mut || panic!("it does not wait"));
        let waits = round.waits_for_settling.unwrap();
        assert_eq!(waits.pull_request, missed);
        assert_eq!(waits.until, waits.since + A_SETTLING_IS_WAITED_FOR);
        let kept = lane::waits_for_settling(state_dir, waits.since);
        assert_eq!(kept, Some(waits), "status reads what the round said");
        assert!(lander.still_waits_for_a_settling());
        end.send(()).unwrap();
        let settled = Turn::Settled {
            pull_request: missed,
        };
        let turns = settles.unwrap().join().unwrap();
        assert_eq!(turns, (settled, Turn::NothingToSettle));
        assert!(!lander.still_waits_for_a_settling());
        let round = queue.round(&mut lander, &mut || {});
        assert_eq!(round.landed[0].pull_requests, [missed, beside]);
        assert_eq!(round.waits_for_settling, None);
        assert_eq!(
            lane::waits_for_settling(state_dir, Timestamp::UNIX_EPOCH),
            None
        );
    });
}

#[test]
fn a_settling_that_never_ends_holds_the_lander_for_the_bound_once_and_one_that_failed_no_more() {
    let (queue, _) = Queue::where_two_conflicts_with_the_branch();
    let clock = &queue.harness.clock;
    let mut settler = queue.settler();
    queue.one_that_missed_a_stack(&mut settler);
    let beside = queue.finishes_beside("beside");
    let mut lander = queue.lander();
    queue.while_it_settles(&mut settler, &mut || {
        let mut waits = || queue.round(&mut lander, &mut || {}).waits_for_settling;
        let first = waits().unwrap();
        clock.advance(A_SETTLING_IS_WAITED_FOR - SignedDuration::from_secs(1));
        assert_eq!(waits(), Some(first), "the bound counts from the first look");
        clock.advance(SignedDuration::from_secs(1));
        let fails = |_: &ToGate<'_>| {
            let why = String::from("killed for memory");
            Ok::<_, Error>(Gated::NoVerdict { why })
        };
        let round = lander.round(&mut { fails }).unwrap();
        assert_eq!(round.waits_for_settling, None);
        assert!(round.no_verdict.is_some(), "{round:?}");
        let round = queue.round(&mut lander, &mut || {});
        assert_eq!(round.landed[0].pull_requests, [beside], "it waits again");
    });
    let next = queue.finishes_beside("next");
    queue.while_it_settles(&mut settler, &mut || {
        let round = queue.round(&mut lander, &mut || {});
        assert!(round.waits_for_settling.is_some(), "a new one: {round:?}");
    });
    let round = queue.round(&mut lander, &mut || {});
    assert_eq!(round.landed[0].pull_requests, [next], "it failed");
}

#[test]
fn a_settling_of_one_that_never_missed_holds_no_stack_back() {
    let (queue, _) = Queue::where_two_conflicts_with_the_branch();
    let beside = queue.finishes_beside("beside");
    queue.while_it_settles(&mut queue.settler(), &mut || {
        let round = queue.one_round();
        assert_eq!(round.landed[0].pull_requests, [beside], "{round:?}");
    });
}

#[test]
fn the_waits_for_company_and_for_a_settling_last_no_longer_together_than_the_longer_one() {
    let company = A_SETTLING_IS_WAITED_FOR * 2;
    let (queue, _) = Queue::where_two_conflicts_with_the_branch();
    let clock = &queue.harness.clock;
    let mut settler = queue.settler();
    queue.one_that_missed_a_stack(&mut settler);
    let mut lander = queue.lander().a_lone_change_waits(Some(company));
    for company_first in [true, false] {
        let beside = queue.finishes_beside(&format!("beside-{company_first}"));
        let began = clock.now();
        if company_first {
            let round = queue.round(&mut lander, &mut || {});
            assert_eq!(round.waits_for_company.unwrap().until, began + company);
            clock.advance(company - SignedDuration::from_mins(1));
        }
        queue.while_it_settles(&mut settler, &mut || {
            let round = queue.round(&mut lander, &mut || {});
            let until = round.waits_for_settling.unwrap().until;
            let bound = [A_SETTLING_IS_WAITED_FOR, company][usize::from(company_first)];
            assert_eq!(until, began + bound);
            clock.advance(until.duration_since(clock.now()));
            if !company_first {
                let round = queue.round(&mut lander, &mut || {});
                assert_eq!(round.waits_for_company.unwrap().until, began + company);
                clock.advance(company - A_SETTLING_IS_WAITED_FOR);
            }
            let round = queue.round(&mut lander, &mut || {});
            assert_eq!(round.landed[0].pull_requests, [beside], "{round:?}");
        });
    }
}

#[test]
fn a_settled_conflict_is_carried_onto_what_landed_meanwhile_and_goes_before_a_later_one() {
    let (queue, _) = Queue::where_two_conflicts_with_the_branch();
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    let settled = Turn::Settled { pull_request: 1 };
    assert_eq!(turn(&mut settler, keeps_both), settled);
    let from = support::git(&queue.harness.origin, &["rev-parse", "main~1"]);
    queue.finishes_from(&from, "three", LIST, "first\nthree\n");
    support::push_elsewhere(&queue.harness.origin, "other.txt", "other");
    let round = queue.round(&mut lander, &mut || {});
    assert_eq!(round.landed[0].pull_requests, [1]);
    assert!(round.conflicts.contains_key(&2), "it pushes no other out");
    assert_eq!(queue.file("other.txt"), "other");
    assert!(queue.file(LIST).contains("one") && queue.file(LIST).contains("two"));
}

#[test]
fn what_a_lane_pushes_itself_wins_over_what_was_settled_for_the_head_before() {
    let (queue, before) = Queue::where_two_conflicts_with_the_branch();
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    turn(&mut settler, keeps_both);
    let pushed = support::commits_straight_to(
        &queue.harness.origin,
        "wf/two",
        &before,
        LIST,
        "first\none\nas the lane settled it\n",
    );
    queue.round(&mut lander, &mut || {});
    assert_eq!(queue.gh.head_of(1), pushed);
    assert_eq!(turn(&mut settler, keeps_both), Turn::NothingToSettle);
    assert!(!queue.file(LIST).contains("two"));
    queue.gh.has_status(&pushed, GATE, "success");
    let as_the_lane = |asked: &ToSettle<'_>| {
        assert_ne!(asked.pull_request, 0);
        keeps_both(asked)
    };
    turn(&mut settler, as_the_lane);
    queue.round(&mut lander, &mut || {});
    assert_eq!(queue.landed(), [1]);
    assert!(queue.file(LIST).contains("as the lane settled it"));
    assert_eq!(queue.gh.head_of(1), pushed, "nothing was pushed over it");
}

#[test]
fn one_pushed_during_or_after_its_settling_does_not_land_as_it_was() {
    let queue = Queue::new();
    let heads = ["two", "three"].map(|name| queue.adds(name).1);
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    let origin = &queue.harness.origin;
    let pushes = |name: &str, before: &str| {
        let branch = format!("wf/{name}");
        support::commits_straight_to(origin, &branch, before, &format!("{name}.txt"), "new")
    };
    queue.main_adds("moved");
    let mut pushed = Vec::new();
    for (pull_request, name) in [(1, "two"), (2, "three")] {
        let settled = settler.turn(&mut |asked: &ToSettle<'_>| {
            if name == "two" {
                pushed.push(pushes(name, &heads[0]));
            }
            Ok::<_, Error>(keeps_both(asked))
        });
        assert_eq!(settled.unwrap(), Turn::Settled { pull_request });
    }
    queue.finishes_beside("beside");
    queue.round(&mut lander, &mut || {
        if pushed.len() == 1 {
            pushed.push(pushes("three", &heads[1]));
        }
    });
    assert!(!queue.landed().contains(&1), "pushed during the settling");
    assert!(!queue.landed().contains(&2), "pushed after the settling");
    assert_eq!([1, 2].map(|number| queue.gh.head_of(number)), pushed[..]);
}

#[test]
fn what_was_settled_onto_one_that_does_not_land_is_settled_anew_and_loses_no_line_the_two_shared() {
    let queue = Queue::new();
    let shared = "shared.txt";
    support::push_elsewhere(&queue.harness.origin, shared, "as it was\n");
    let from = support::remote_head(&queue.harness);
    let origin = &queue.harness.origin;
    let heads = ["one", "two"].map(|name| {
        let branch = format!("wf/{name}");
        let half =
            support::commits_straight_to(origin, &branch, &from, shared, "both changed it\n");
        let text = format!("first\n{name}\n");
        let head = support::commits_straight_to(origin, &branch, &half, LIST, &text);
        queue.gh.has_status(&head, GATE, "success");
        queue.gh.opened(&branch, name);
        head
    });
    support::push_elsewhere(origin, LIST, "first\nzero\n");
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    for pull_request in [1, 2] {
        assert_eq!(
            turn(&mut settler, keeps_both),
            Turn::Settled { pull_request }
        );
    }
    queue.gh.has_status(&heads[0], "another check", "failure");
    let round = queue.round(&mut lander, &mut || {});
    assert!(round.conflicts.contains_key(&2), "{round:?}");
    assert_eq!(
        turn(&mut settler, keeps_both),
        Turn::Settled { pull_request: 2 }
    );
    queue.round(&mut lander, &mut || {});
    assert_eq!(queue.landed(), [2]);
    assert_eq!(queue.file(shared).trim(), "both changed it");
}

#[test]
fn what_was_settled_onto_a_stack_that_fails_is_not_used_without_it() {
    let queue = Queue::new();
    let shared = "shared.txt";
    support::push_elsewhere(&queue.harness.origin, shared, "as it was\n");
    let from = support::remote_head(&queue.harness);
    let origin = &queue.harness.origin;
    queue.finishes("one", shared, "both changed it\n");
    let half = support::commits_straight_to(origin, "wf/two", &from, shared, "both changed it\n");
    let head = support::commits_straight_to(origin, "wf/two", &half, LIST, "first\ntwo\n");
    support::push_elsewhere(origin, LIST, "first\nzero\n");
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    lander
        .round(&mut |asked: &ToGate<'_>| {
            if asked.pull_requests == [1] {
                if queue.gh.pull_requests().len() == 1 {
                    queue.gh.has_status(&head, GATE, "success");
                    queue.gh.opened("wf/two", "two");
                    turn(&mut settler, keeps_both);
                }
                let why = String::from("exit code 101");
                let output = String::from("red");
                return Ok::<_, Error>(Gated::Failed {
                    why,
                    output,
                    failed_tests: Vec::new(),
                });
            }
            Ok(Gated::Passed { job: JobId(1) })
        })
        .unwrap();
    let round = queue.round(&mut lander, &mut || {});
    assert!(round.conflicts.contains_key(&2), "{round:?}");
    turn(&mut settler, keeps_both);
    queue.round(&mut lander, &mut || {});
    assert_eq!(queue.landed(), [2]);
    assert_eq!(queue.file(shared).trim(), "both changed it");
}

#[test]
fn one_that_conflicts_with_the_branch_is_settled_there_and_needs_none_that_wait_beside_it() {
    let queue = Queue::new();
    let (_, clean) = queue.finishes("clean", "clean.txt", "clean");
    let (conflicts, _) = queue.adds("two");
    support::push_elsewhere(&queue.harness.origin, LIST, "first\none\n");
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    turn(&mut settler, keeps_both);
    queue.gh.has_status(&clean, "another check", "failure");
    let round = queue.round(&mut lander, &mut || {});
    assert_eq!(round.landed[0].pull_requests, [conflicts], "{round:?}");
}

#[test]
fn a_fork_from_a_branch_named_as_a_units_hides_nothing_the_lander_says() {
    let (queue, _) = Queue::where_two_conflicts_with_the_branch();
    queue.lets_the_lander_say_what_it_does();
    fork_opens_from(&queue.gh.state, "wf/two", "", "[]");
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    turn(&mut settler, leaves_the_markers);
    queue.round(&mut lander, &mut || {});
    assert!(queue.says_it_settles(), "{:?}", queue.said());
}

fn cannot_run(_: &ToSettle<'_>) -> Settling {
    Settling::CouldNotRun {
        why: String::from("exit code 127"),
    }
}

#[test]
fn a_conflict_waits_for_a_command_that_cannot_run_and_goes_to_its_lane_only_after_ten_minutes() {
    let (queue, _) = Queue::where_two_conflicts_with_the_branch();
    queue.lets_the_lander_say_what_it_does();
    let minute = Arc::new(AtomicI64::new(0));
    let read = Arc::clone(&minute);
    let clock = move || Timestamp::from_second(60 * read.load(Ordering::SeqCst)).unwrap();
    let mut lander = queue.lander().reads_clock_with(clock.clone());
    let mut settler = ConflictSettler::new(
        queue.plain_lander().reads_clock_with(clock),
        queue.conflicts.clone(),
    );
    let mut tried_at = Vec::new();
    for now in [0, 8, 9, 10] {
        minute.store(now, Ordering::SeqCst);
        let ended = settler.turn(&mut |asked| {
            tried_at.push(now);
            if now == 8 {
                minute.store(10, Ordering::SeqCst);
                queue.round(&mut lander, &mut || {});
                assert!(!queue.says_it_settles(), "a slow try holds conflicts back");
                minute.store(now, Ordering::SeqCst);
            }
            Ok::<_, Error>(cannot_run(asked))
        });
        assert!(matches!(ended, Ok(Turn::CouldNotRun { why }) if why == "exit code 127"));
        if now != 8 {
            queue.round(&mut lander, &mut || {});
            assert_eq!(queue.says_it_settles(), now < 10, "at minute {now}");
        }
    }
    assert_eq!(tried_at, [0, 8, 10], "it waits longer after each");
    minute.store(90, Ordering::SeqCst);
    let (settled, log) = captured(|| turn(&mut settler, keeps_both));
    assert_eq!(settled, Turn::Settled { pull_request: 1 });
    let moved = log.named("conflict.moved").pop().unwrap();
    assert_eq!(
        moved["tries"], "1",
        "one the command could not run for is no try"
    );
    assert_eq!(turn(&mut settler, keeps_both), Turn::NothingToSettle);
    queue.round(&mut lander, &mut || assert!(queue.says_it_settles()));
    assert_eq!(queue.landed(), [1]);
}

#[test]
fn a_conflict_that_alone_stops_the_command_keeps_no_other_waiting_and_goes_to_its_lane() {
    let queue = Queue::new();
    queue.adds("one");
    queue.adds("two");
    support::push_elsewhere(&queue.harness.origin, LIST, "first\nzero\n");
    let minute = Arc::new(AtomicI64::new(0));
    let read = Arc::clone(&minute);
    let clock = move || Timestamp::from_second(60 * read.load(Ordering::SeqCst)).unwrap();
    let mut settler = ConflictSettler::new(
        queue.plain_lander().reads_clock_with(clock),
        queue.conflicts.clone(),
    );
    let dies_on_the_first = |asked: &ToSettle<'_>| match asked.pull_request {
        1 => cannot_run(asked),
        _ => keeps_both(asked),
    };
    assert!(matches!(
        turn(&mut settler, dies_on_the_first),
        Turn::CouldNotRun { .. }
    ));
    minute.store(1, Ordering::SeqCst);
    assert_eq!(
        turn(&mut settler, dies_on_the_first),
        Turn::Settled { pull_request: 2 }
    );
    assert!(matches!(
        turn(&mut settler, dies_on_the_first),
        Turn::LeftToItsLane {
            pull_request: 1,
            ..
        }
    ));
    assert_eq!(
        lane::settle_command(&queue.harness.state_dir).cannot_run(),
        None
    );
    assert_eq!(turn(&mut settler, dies_on_the_first), Turn::NothingToSettle);
}

#[test]
fn a_lander_started_again_tries_a_command_that_could_not_run_at_once() {
    let (queue, _) = Queue::where_two_conflicts_with_the_branch();
    let kept = || lane::settle_command(&queue.harness.state_dir);
    let mut settler = queue.settler();
    turn(&mut settler, cannot_run);
    let last = kept().cannot_run().cloned().unwrap();
    assert_eq!(last.why, "exit code 127");
    assert!(matches!(
        turn(&mut settler, keeps_both),
        Turn::CouldNotRun { .. }
    ));
    drop(settler);
    assert_eq!(kept().cannot_run(), None);
    assert_eq!(
        turn(&mut queue.settler(), keeps_both),
        Turn::Settled { pull_request: 1 }
    );
}

#[test]
fn a_waiting_one_that_another_was_settled_onto_goes_under_it_in_the_same_stack() {
    let queue = Queue::new();
    queue.adds("one");
    queue.adds("two");
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    assert_eq!(
        turn(&mut settler, keeps_both),
        Turn::Settled { pull_request: 2 }
    );
    let round = queue.round(&mut lander, &mut || {});
    assert_eq!(round.landed[0].pull_requests, [1, 2]);
}

#[test]
fn a_lander_with_nothing_to_check_says_that_conflicts_are_settled_and_says_it_once() {
    let (queue, two) = Queue::where_two_conflicts_with_the_branch();
    queue.lets_the_lander_say_what_it_does();
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    queue.round(&mut lander, &mut || {});
    assert_eq!(queue.said(), [""; 0]);
    let interrupted = |_: &ToSettle<'_>| Settling::Interrupted { why: String::new() };
    turn(&mut settler, interrupted);
    queue.round(&mut lander, &mut || {});
    let said = queue.said();
    assert!(queue.says_it_settles() && queue.says(&two), "{said:?}");
    queue.round(&mut lander, &mut || {});
    assert!(
        queue.says_it_settles() && queue.says(&two),
        "{:?}",
        queue.said()
    );
}

#[test]
fn one_not_settled_is_said_to_be_left_to_its_lane_at_that_head_only_and_until_the_lander_ends() {
    let (queue, two) = Queue::where_two_conflicts_with_the_branch();
    queue.lets_the_lander_say_what_it_does();
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    let left = turn(&mut settler, |_| Settling::NotSettled {
        why: String::from("the two contradict each other"),
    });
    assert!(matches!(
        left,
        Turn::LeftToItsLane {
            pull_request: 1,
            ..
        }
    ));
    assert_eq!(turn(&mut settler, keeps_both), Turn::NothingToSettle);
    queue.round(&mut lander, &mut || {});
    assert!(queue.says_it_leaves(&two), "{:?}", queue.said());
    assert!(!queue.says(&two));
    support::commits_straight_to(&queue.harness.origin, "wf/two", &two, "new.txt", "new");
    turn(&mut settler, keeps_both);
    queue.round(&mut lander, &mut || {});
    assert!(!queue.says_it_leaves(&two), "{:?}", queue.said());
    assert!(queue.says_it_settles());
    lander.ends();
    assert_eq!(queue.said(), [""; 0]);
}

fn leaves_the_markers(asked: &ToSettle<'_>) -> Settling {
    support::git(asked.tree, &["add", "--all"]);
    Settling::BothSidesKept
}

fn leaves_it_unmerged(_: &ToSettle<'_>) -> Settling {
    Settling::BothSidesKept
}

fn commits_it(asked: &ToSettle<'_>) -> Settling {
    keeps_both(asked);
    support::git(asked.tree, &["commit", "-q", "-m", "settled"]);
    Settling::BothSidesKept
}

fn aborts_it(asked: &ToSettle<'_>) -> Settling {
    support::git(asked.tree, &["merge", "--abort"]);
    Settling::BothSidesKept
}

fn edits_after_staging(asked: &ToSettle<'_>) -> Settling {
    keeps_both(asked);
    std::fs::write(asked.tree.join(LIST), "edited later\n").unwrap();
    Settling::BothSidesKept
}

fn leaves_a_new_file_out(asked: &ToSettle<'_>) -> Settling {
    keeps_both(asked);
    std::fs::write(asked.tree.join("moved-here.txt"), "text").unwrap();
    Settling::BothSidesKept
}

#[test]
fn a_merge_left_undone_never_takes_a_place_in_a_stack() {
    let ways: [(&str, Settles); 6] = [
        ("conflict markers", leaves_the_markers),
        ("unmerged", leaves_it_unmerged),
        ("ended the merge", commits_it),
        ("ended the merge", aborts_it),
        ("list.txt is changed and not staged", edits_after_staging),
        (
            "moved-here.txt is changed and not staged",
            leaves_a_new_file_out,
        ),
    ];
    let queue = Queue::new();
    let left = ways.map(|(says, way)| {
        let beside = queue.gh.pull_requests().len();
        (queue.adds(&format!("beside-{beside}")).0, says, way)
    });
    queue.main_adds("moved");
    let mut settler = queue.settler();
    for (number, says, way) in left {
        let Turn::LeftToItsLane { pull_request, why } = turn(&mut settler, way) else {
            panic!("{says}: it was taken");
        };
        assert_eq!(pull_request, number, "{says}");
        assert!(why.contains(says), "{says}: {why}");
    }
    queue.one_round();
    assert_eq!(queue.landed(), [0; 0]);
}

#[test]
fn a_settler_that_ends_takes_back_that_it_settles_and_keeps_what_it_settled() {
    let queue = Queue::new();
    queue.lets_the_lander_say_what_it_does();
    queue.adds("one");
    queue.adds("two");
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    queue.round(&mut lander, &mut || {
        turn(&mut settler, keeps_both);
    });
    assert!(queue.says_it_settles());
    drop(settler);
    let round = queue.round(&mut lander, &mut || assert!(!queue.says_it_settles()));
    assert_eq!(round.landed[0].pull_requests, [2]);
    assert_eq!(queue.said(), [""; 0]);
}

#[test]
fn what_no_longer_fits_is_not_held_once_nothing_settles_it() {
    let queue = Queue::new();
    queue.lets_the_lander_say_what_it_does();
    queue.adds("one");
    let (_, two) = queue.adds("two");
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    queue.round(&mut lander, &mut || {
        turn(&mut settler, keeps_both);
    });
    assert!(queue.says(&two));
    drop(settler);
    support::push_elsewhere(&queue.harness.origin, LIST, "all else\n");
    assert!(
        queue
            .round(&mut lander, &mut || {})
            .conflicts
            .contains_key(&2)
    );
    queue.round(&mut lander, &mut || {});
    assert_eq!(queue.said(), [""; 0]);
}

#[test]
fn looks_that_fail_one_after_another_hand_conflicts_back_and_one_alone_does_not() {
    let (queue, _) = Queue::where_two_conflicts_with_the_branch();
    queue.lets_the_lander_say_what_it_does();
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    let mut fails = || {
        let ended = settler.turn(&mut |_: &ToSettle<'_>| {
            Err::<Settling, _>(Error::Io {
                what: "read",
                path: PathBuf::from("nothing"),
                source: std::io::Error::other("made up"),
            })
        });
        assert!(ended.is_err());
    };
    fails();
    queue.round(&mut lander, &mut || {});
    assert!(queue.says_it_settles());
    for _ in 1..FAILED_LOOKS_BORNE {
        fails();
    }
    queue.round(&mut lander, &mut || {});
    assert!(!queue.says_it_settles(), "{:?}", queue.said());
    fails();
    queue.round(&mut lander, &mut || {});
    assert!(!queue.says_it_settles(), "{:?}", queue.said());
}

#[test]
fn one_that_conflicts_again_and_again_is_left_to_its_lane() {
    let (queue, _) = Queue::where_two_conflicts_with_the_branch();
    let mut settler = queue.settler();
    let interrupted = |_: &ToSettle<'_>| Settling::Interrupted { why: String::new() };
    for _ in 2..MOST_TRIES_AT_A_CONFLICT {
        let ended = turn(&mut settler, interrupted);
        assert!(matches!(ended, Turn::Interrupted { .. }), "{ended:?}");
    }
    for again in ["another", "one more"] {
        assert_eq!(
            turn(&mut settler, keeps_both),
            Turn::Settled { pull_request: 1 }
        );
        support::push_elsewhere(&queue.harness.origin, LIST, &format!("{again}\n"));
    }
    assert!(matches!(
        turn(&mut settler, |_| panic!("it is tried once more")),
        Turn::LeftToItsLane { .. }
    ));
}

#[test]
fn a_file_written_from_the_others_is_written_again_after_the_rest_is_settled() {
    let queue = Queue::new();
    support::push_elsewhere(&queue.harness.origin, LISTING, "none\n");
    let from = support::remote_head(&queue.harness);
    for name in ["one", "two"] {
        let branch = format!("wf/{name}");
        let origin = &queue.harness.origin;
        let part = format!("part-{name}");
        let head = support::commits_straight_to(origin, &branch, &from, &part, name);
        let head =
            support::commits_straight_to(origin, &branch, &head, LISTING, &format!("{part}\n"));
        let head =
            support::commits_straight_to(origin, &branch, &head, LIST, &format!("first\n{name}\n"));
        queue.gh.has_status(&head, GATE, "success");
        queue.gh.opened(&branch, name);
    }
    let mut lander = queue.lander().resolve_with(vec![writes_the_listing()]);
    let mut settler = ConflictSettler::new(
        queue
            .plain_lander()
            .resolve_with(vec![writes_the_listing()]),
        queue.conflicts.clone(),
    );
    queue.round(&mut lander, &mut || {
        let settled = turn(&mut settler, |asked| {
            assert_eq!(
                asked.conflicted,
                [LIST],
                "a session is never handed the listing"
            );
            keeps_both(asked)
        });
        assert_eq!(settled, Turn::Settled { pull_request: 2 });
    });
    queue.round(&mut lander, &mut || {});
    assert_eq!(queue.landed(), [1, 2]);
    assert_eq!(queue.file(LISTING).trim(), "part-one\npart-two");
}

#[test]
fn one_handed_over_waits_for_its_conflict_to_be_settled_and_goes_back_only_if_it_is_not() {
    let queue = Queue::new();
    let origin = &queue.harness.origin;
    support::push_elsewhere(origin, LISTING, "old\n");
    let from = support::remote_head(&queue.harness);
    let repo = Repo::new(&queue.harness.root);
    let files = [LIST, LISTING];
    let [settled, not_settled] = files.map(|file| {
        let branch = format!("chat/{file}");
        support::commits_straight_to(origin, &branch, &from, file, "two\n");
        let handed = queue.gh.opened(&branch, file);
        lane::hand_over(&queue.gh.shared(), &repo, handed, Timestamp::UNIX_EPOCH)
            .unwrap()
            .unwrap();
        handed
    });
    for file in files {
        support::push_elsewhere(origin, file, "one\n");
    }
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    let ended = turn(&mut settler, |_| Settling::Interrupted {
        why: String::new(),
    });
    assert!(matches!(ended, Turn::Interrupted { .. }));
    let round = queue.round(&mut lander, &mut || {});
    let conflicts: Vec<u64> = round.conflicts.keys().copied().collect();
    assert_eq!(conflicts, [settled, not_settled], "{round:?}");
    assert_eq!(round.sent_back, [0; 0]);
    for _ in files {
        turn(&mut settler, |asked| match asked.conflicted {
            [file] if file == LIST => keeps_both(asked),
            _ => leaves_the_markers(asked),
        });
    }
    let round = queue.round(&mut lander, &mut || {});
    assert_eq!(round.landed[0].pull_requests, [settled]);
    assert_eq!(round.sent_back, [not_settled], "{round:?}");
}

#[test]
fn one_the_lander_will_not_take_is_left_to_its_lane_until_its_gate_passed() {
    let queue = Queue::new();
    queue.lets_the_lander_say_what_it_does();
    let from = support::remote_head(&queue.harness);
    let origin = &queue.harness.origin;
    let head = support::commits_straight_to(origin, "wf/two", &from, LIST, "first\ntwo\n");
    queue.gh.opened("wf/two", "two");
    support::push_elsewhere(origin, LIST, "first\none\n");
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    assert_eq!(turn(&mut settler, keeps_both), Turn::NothingToSettle);
    queue.round(&mut lander, &mut || {});
    assert!(queue.says_it_settles() && queue.says_it_leaves(&head));
    queue.gh.has_status(&head, GATE, "success");
    assert_eq!(
        turn(&mut settler, keeps_both),
        Turn::Settled { pull_request: 1 }
    );
    queue.round(&mut lander, &mut || {
        assert!(!queue.says_it_leaves(&head), "{:?}", queue.said());
    });
    assert_eq!(queue.landed(), [1]);
}

#[derive(Default)]
struct Asked {
    of_the_command: Vec<Vec<String>>,
    of_the_check: Vec<Vec<String>>,
}

impl Asked {
    fn turn(&mut self, settler: &mut ConflictSettler, command: Settles, check: Settles) -> Turn {
        settler
            .turn(&mut |asked: &ToSettle<'_>| {
                Ok::<_, Error>(if asked.was_all_solved_before() {
                    self.of_the_check.push(asked.reused.to_vec());
                    check(asked)
                } else {
                    self.of_the_command.push(asked.conflicted.to_vec());
                    command(asked)
                })
            })
            .unwrap()
    }
}

fn compiles(_: &ToSettle<'_>) -> Settling {
    Settling::BothSidesKept
}

const TWELVE: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n";

struct AboveOneThatLeaves {
    queue: Queue,
    below: String,
}

impl AboveOneThatLeaves {
    fn new() -> AboveOneThatLeaves {
        static MADE: MadeOnce = MadeOnce::new();
        let queue = Queue::copied_from(&MADE, AboveOneThatLeaves::makes_its_queue);
        let below = queue.gh.head_of(1);
        AboveOneThatLeaves { queue, below }
    }

    fn makes_its_queue() -> Queue {
        let queue = Queue::new();
        let origin = &queue.harness.origin;
        support::push_elsewhere(origin, "beside.txt", "beside\n");
        support::push_elsewhere(origin, "long.txt", TWELVE);
        let from = support::remote_head(&queue.harness);
        queue.finishes("below", "below.txt", "below\n");
        let long = TWELVE
            .replace("1\n2\n", "two\n2\n")
            .replace("12\n", "two\n");
        let half = support::commits_straight_to(origin, "wf/two", &from, "long.txt", &long);
        let head = support::commits_straight_to(origin, "wf/two", &half, LIST, "first\ntwo\n");
        queue.gh.has_status(&head, GATE, "success");
        queue.gh.opened("wf/two", "two");
        support::push_elsewhere(origin, "below.txt", "main\n");
        support::push_elsewhere(origin, LIST, "first\none\n");
        queue
    }

    fn settled_by(&self, command: Settles) -> (ConflictSettler, Asked) {
        self.settled_with(self.queue.reusing_settler(), command)
    }

    fn settled_with(
        &self,
        mut settler: ConflictSettler,
        command: Settles,
    ) -> (ConflictSettler, Asked) {
        let mut asked = Asked::default();
        for pull_request in [1, 2] {
            let settled = asked.turn(&mut settler, command, compiles);
            assert_eq!(settled, Turn::Settled { pull_request });
        }
        assert_eq!(asked.of_the_command, [["below.txt"], [LIST]]);
        asked.of_the_command.clear();
        (settler, asked)
    }

    fn once_the_one_below_left() -> (Queue, ConflictSettler, Asked) {
        static MADE: MadeOnce = MadeOnce::new();
        AboveOneThatLeaves::left_after_settling_by(keeps_both, &MADE)
    }

    fn left_after_settling_by(
        command: Settles,
        made: &MadeOnce,
    ) -> (Queue, ConflictSettler, Asked) {
        let queue = Queue::copied_from(made, || {
            let above = AboveOneThatLeaves::new();
            above.settled_by(command);
            above.the_one_below_leaves();
            above.queue
        });
        let settler = queue.reusing_settler();
        (queue, settler, Asked::default())
    }

    fn the_one_below_leaves(&self) {
        self.queue
            .gh
            .has_status(&self.below, "another check", "failure");
    }
}

const TWO_SETTLED: Turn = Turn::Settled { pull_request: 2 };

#[test]
fn a_conflict_solved_before_is_solved_so_again_when_a_change_below_leaves_the_group() {
    let (queue, mut settler, mut asked) = AboveOneThatLeaves::once_the_one_below_left();
    let mut lander = queue.lander();
    let round = queue.round(&mut lander, &mut || {});
    assert!(round.conflicts.contains_key(&2), "{round:?}");
    assert_eq!(asked.turn(&mut settler, keeps_both, compiles), TWO_SETTLED);
    assert_eq!(asked.of_the_command.len(), 0, "it was called again");
    assert_eq!(asked.of_the_check, [[LIST]]);
    queue.round(&mut lander, &mut || {});
    assert_eq!(queue.landed(), [2]);
    assert_eq!(queue.file(LIST), "first\ntwo\none");
    assert_eq!(queue.file("below.txt"), "main");
    assert!(queue.solutions_kept_for(2));
    let nothing = asked.turn(&mut settler, keeps_both, compiles);
    assert_eq!(nothing, Turn::NothingToSettle);
    assert!(!queue.solutions_kept_for(2), "it is kept after it landed");
}

fn compiles_if_all_is_merged_and_the_listing_is_right(asked: &ToSettle<'_>) -> Settling {
    let unmerged = support::git(asked.tree, &["ls-files", "--unmerged"]);
    if !unmerged.is_empty() {
        return Settling::CouldNotRun { why: unmerged };
    }
    let listing = std::fs::read_to_string(asked.tree.join(LISTING)).unwrap();
    assert_eq!(listing, "part-one\npart-two\n");
    Settling::BothSidesKept
}

#[test]
fn a_written_file_in_conflict_beside_solved_ones_is_written_before_they_are_checked() {
    let above = AboveOneThatLeaves::new();
    let queue = &above.queue;
    let origin = &queue.harness.origin;
    let mut head = queue.gh.head_of(2);
    for (file, text) in [("part-two", "two"), (LISTING, "part-two\n")] {
        head = support::commits_straight_to(origin, "wf/two", &head, file, text);
    }
    queue.gh.has_status(&head, GATE, "success");
    support::push_elsewhere(origin, "part-one", "one");
    support::push_elsewhere(origin, LISTING, "part-one\n");
    let plain = queue
        .plain_lander()
        .resolve_with(vec![writes_the_listing()]);
    let settler = ConflictSettler::new(plain, queue.conflicts.clone()).reuses_solutions();
    let (mut settler, mut asked) = above.settled_with(settler, keeps_both);
    above.the_one_below_leaves();
    let check = compiles_if_all_is_merged_and_the_listing_is_right;
    assert_eq!(asked.turn(&mut settler, keeps_both, check), TWO_SETTLED);
    assert_eq!(asked.of_the_command.len(), 0, "it was called again");
    assert_eq!(asked.of_the_check, [[LIST]]);
    let mut lander = queue.lander().resolve_with(vec![writes_the_listing()]);
    queue.round(&mut lander, &mut || {});
    assert_eq!(queue.landed(), [2]);
    assert_eq!(queue.file(LISTING), "part-one\npart-two");
}

#[test]
fn a_new_conflict_beside_a_solved_one_calls_the_command_for_its_file_only() {
    let (queue, mut settler, mut asked) = AboveOneThatLeaves::once_the_one_below_left();
    let settles_what_is_left = |asked: &ToSettle<'_>| {
        assert_eq!(asked.reused, [LIST]);
        let list = support::git(asked.tree, &["show", &format!(":{LIST}")]);
        assert_eq!(list, "first\ntwo\none");
        keeps_both(asked)
    };
    let one_conflict = TWELVE.replace("12\n", "main\n");
    let one_more = one_conflict.replace("1\n2\n", "main\n2\n");
    for long in [one_conflict, one_more] {
        support::push_elsewhere(&queue.harness.origin, "long.txt", &long);
        let again = asked.turn(&mut settler, settles_what_is_left, compiles);
        assert_eq!(again, TWO_SETTLED);
        assert_eq!(asked.of_the_command.last().unwrap(), &["long.txt"]);
    }
    support::push_elsewhere(&queue.harness.origin, LIST, "first\nuno\n");
    let changed = asked.turn(&mut settler, keeps_both, compiles);
    assert_eq!(changed, TWO_SETTLED);
    let last = asked.of_the_command.last().unwrap();
    assert_eq!(last, &[LIST], "a part that changed is not the one solved");
    assert!(asked.of_the_check.is_empty());
}

fn does_not_compile(_: &ToSettle<'_>) -> Settling {
    Settling::NotSettled {
        why: String::from("missing field"),
    }
}

#[test]
fn a_solution_that_does_not_compile_again_goes_to_the_command_and_is_offered_no_more() {
    let (_queue, mut settler, mut asked) = AboveOneThatLeaves::once_the_one_below_left();
    let sees_the_markers = |asked: &ToSettle<'_>| {
        let list = std::fs::read_to_string(asked.tree.join(LIST)).unwrap();
        assert!(list.contains("<<<<<<<"), "{list}");
        Settling::Interrupted { why: String::new() }
    };
    let ended = asked.turn(&mut settler, sees_the_markers, does_not_compile);
    assert!(matches!(ended, Turn::Interrupted { .. }), "{ended:?}");
    assert_eq!(asked.of_the_check, [[LIST]]);
    assert_eq!(asked.of_the_command.last().unwrap(), &[LIST]);
    let ended = asked.turn(&mut settler, keeps_both, compiles);
    assert_eq!(ended, TWO_SETTLED);
    assert_eq!(asked.of_the_check.len(), 1, "it was offered again");
    assert_eq!(asked.of_the_command.len(), 2);
}

#[test]
fn a_check_that_cannot_run_leaves_the_conflict_to_the_command_and_keeps_the_solution() {
    let (_queue, mut settler, mut asked) = AboveOneThatLeaves::once_the_one_below_left();
    let interrupted = |_: &ToSettle<'_>| Settling::Interrupted { why: String::new() };
    asked.turn(&mut settler, interrupted, cannot_run);
    assert_eq!(asked.of_the_command.len(), 1);
    assert_eq!(asked.turn(&mut settler, keeps_both, compiles), TWO_SETTLED);
    assert_eq!(asked.of_the_command.len(), 1);
    assert_eq!(asked.of_the_check.len(), 2);
}

#[test]
fn what_was_mended_beside_the_conflict_comes_with_its_solution_or_neither_is_used() {
    static MADE: MadeOnce = MadeOnce::new();
    let mends_another_file = |asked: &ToSettle<'_>| {
        if asked.pull_request == 1 {
            return keeps_both(asked);
        }
        std::fs::write(asked.tree.join("beside.txt"), "mended\n").unwrap();
        support::git(asked.tree, &["add", "beside.txt"]);
        keeps_both(asked)
    };
    for mend_still_fits in [true, false] {
        let (queue, mut settler, mut asked) =
            AboveOneThatLeaves::left_after_settling_by(mends_another_file, &MADE);
        if !mend_still_fits {
            support::push_elsewhere(&queue.harness.origin, "beside.txt", "changed\n");
        }
        assert_eq!(asked.turn(&mut settler, keeps_both, compiles), TWO_SETTLED);
        assert_eq!(asked.of_the_check.len(), usize::from(mend_still_fits));
        if mend_still_fits {
            queue.round(&mut queue.lander(), &mut || {});
            assert_eq!(queue.file("beside.txt"), "mended");
        }
    }
}

#[test]
fn a_conflict_solved_as_before_uses_no_try() {
    let (queue, _) = Queue::where_two_conflicts_with_the_branch();
    let conflicts = support::remote_head(&queue.harness);
    support::push_elsewhere(&queue.harness.origin, "rewound.txt", "");
    let mut asked = Asked::default();
    let mut settler = queue.reusing_settler();
    for reuses in 0..=2 {
        let (ended, log) = captured(|| asked.turn(&mut settler, keeps_both, compiles));
        assert_eq!(ended, Turn::Settled { pull_request: 1 });
        let settled = log.named("conflict.moved").pop().unwrap();
        assert_eq!(settled["tries"], "1");
        assert_eq!(settled["reuses"], reuses.to_string());
        let origin = &queue.harness.origin;
        support::commits_straight_to(origin, "main", &conflicts, &format!("{reuses}.txt"), "");
    }
    assert_eq!(asked.of_the_command.len(), 1);
    assert_eq!(asked.of_the_check.len(), 2);
}

impl Queue {
    fn repairs(&self, number: u64, file: &str, text: &str) {
        let tip = support::remote_head(&self.harness);
        let branch = self.gh.branch_of(number);
        let origin = &self.harness.origin;
        let head = support::commits_straight_to(origin, &branch, &tip, file, text);
        self.gh.has_status(&head, GATE, "success");
    }

    fn main_adds(&self, line: &str) {
        let text = format!("{}\n{line}\n", self.file(LIST));
        support::push_elsewhere(&self.harness.origin, LIST, &text);
    }

    fn repairs_adding(&self, number: u64, line: &str) {
        self.repairs(number, LIST, &format!("{}\n{line}\n", self.file(LIST)));
    }

    fn one_round(&self) -> StackRound {
        self.round(&mut self.lander(), &mut || {})
    }

    fn conflicts_on_two_heads(&self, line: &str) -> u64 {
        let (number, _) = self.adds(line);
        self.main_adds("moved");
        assert!(self.one_round().conflicts.contains_key(&number));
        self.repairs_adding(number, line);
        self.main_adds("moved again");
        number
    }

    fn where_one_conflicts_on_two_heads() -> (Queue, u64) {
        static MADE: MadeOnce = MadeOnce::new();
        let queue = Queue::copied_from(&MADE, || {
            let queue = Queue::new();
            queue.conflicts_on_two_heads("repaired");
            queue
        });
        (queue, 1)
    }

    fn where_the_files_of_one_are_kept_still() -> (Queue, u64) {
        static MADE: MadeOnce = MadeOnce::new();
        let queue = Queue::copied_from(&MADE, || {
            let (queue, _) = Queue::where_one_conflicts_on_two_heads();
            queue.one_round();
            queue
        });
        (queue, 1)
    }
}

#[test]
fn a_second_conflict_keeps_its_files_still_until_it_lands_and_only_those_files() {
    let (queue, repaired) = Queue::where_one_conflicts_on_two_heads();
    let (newer, _) = queue.finishes("newer", LIST, &format!("newer\n{}\n", queue.file(LIST)));
    let (beside, _) = queue.finishes("beside", "other.txt", "other");
    let (round, log) = captured(|| queue.one_round());
    assert_eq!(round.landed[0].pull_requests, [beside]);
    let kept = &log.named("kept_still.moved")[0];
    let held = &log.named("stack_lander.held_back")[0];
    assert_eq!(kept["to"], "kept_still");
    assert_eq!(held["pull_request"], newer.to_string());
    assert_eq!(held["behind"], repaired.to_string());
    assert_eq!(held["until"], kept["until"]);
    assert!(held["files"].contains(LIST));
    assert!(queue.one_round().landed.is_empty());
    queue.repairs_adding(repaired, "repaired");
    assert_eq!(queue.one_round().landed[0].pull_requests, [repaired]);
    assert_eq!(queue.one_round().landed[0].pull_requests, [newer]);
}

type Passes = fn(&Path) -> bool;

fn is_mended(tree: &Path) -> bool {
    let list = std::fs::read_to_string(tree.join(LIST)).unwrap();
    list.contains("mended")
}

impl Queue {
    fn round_where(&self, lander: &mut StackLander, passes: Passes) -> StackRound {
        lander
            .round(&mut |asked: &ToGate<'_>| {
                self.checked.borrow_mut().push(asked.commit.to_owned());
                Ok::<_, Error>(if passes(asked.tree) {
                    Gated::Passed { job: JobId(1) }
                } else {
                    Gated::Failed {
                        why: String::from("exit 1"),
                        output: String::new(),
                        failed_tests: Vec::new(),
                    }
                })
            })
            .unwrap()
    }

    fn adds_above(&self, line: &str) -> u64 {
        let text = format!("{line}\n{}\n", self.file(LIST));
        self.finishes(line, LIST, &text).0
    }
}

#[test]
fn what_mends_a_failing_branch_is_not_held_back_behind_one_no_lane_can_finish() {
    let (queue, repaired) = Queue::where_the_files_of_one_are_kept_still();
    let mends = queue.adds_above("mended");
    let mut lander = queue.lander();
    let round = queue.round_where(&mut lander, is_mended);
    assert_eq!(round.landed[0].pull_requests, [mends], "{round:?}");
    queue.adds_above("newer");
    let checked = queue.checked.borrow().len();
    for _ in 0..2 {
        let round = queue.round_where(&mut lander, is_mended);
        assert!(round.landed.is_empty(), "the newer one waits: {round:?}");
    }
    assert_eq!(queue.checked.borrow().len(), checked, "the branch passed");
    queue.repairs_adding(repaired, "repaired");
    let round = queue.round_where(&mut lander, is_mended);
    assert_eq!(round.landed[0].pull_requests, [repaired]);
}

#[test]
fn what_mends_a_failing_branch_lands_though_the_one_kept_still_fails_with_the_branch() {
    let (queue, repaired) = Queue::where_the_files_of_one_are_kept_still();
    queue.repairs_adding(repaired, "repaired");
    let mends = queue.adds_above("mended");
    let mut lander = queue.lander();
    let round = queue.round_where(&mut lander, is_mended);
    assert_eq!(round.fail_with_the_branch, [repaired], "{round:?}");
    let round = queue.round_where(&mut lander, is_mended);
    assert_eq!(round.landed[0].pull_requests, [repaired, mends]);
}

#[test]
fn a_conflict_of_what_mends_a_failing_branch_is_settled_though_its_files_are_kept_still() {
    let queue = Queue::new();
    let (mends, _) = queue.adds("mended");
    let gate_says = |number, state| queue.gh.has_status(&queue.gh.head_of(number), GATE, state);
    gate_says(mends, "pending");
    let repaired = queue.conflicts_on_two_heads("repaired");
    queue.one_round();
    gate_says(repaired, "pending");
    gate_says(mends, "success");
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    assert_eq!(turn(&mut settler, keeps_both), Turn::NothingToSettle);
    queue.round_where(&mut lander, is_mended);
    let settled = Turn::Settled {
        pull_request: mends,
    };
    assert_eq!(turn(&mut settler, keeps_both), settled);
    let round = queue.round_where(&mut lander, is_mended);
    assert_eq!(round.landed[0].pull_requests, [mends]);
}

#[test]
fn files_are_kept_still_again_once_a_branch_that_failed_passes() {
    let (queue, _) = Queue::where_the_files_of_one_are_kept_still();
    let newer = queue.adds_above("newer");
    let mut lander = queue.lander();
    let round = queue.round_where(&mut lander, |_| false);
    assert_eq!(round.fail_with_the_branch, [newer], "{round:?}");
    let head = queue.gh.head_of(newer);
    queue.gh.has_status(&head, GATE, "pending");
    let (bad, _) = queue.finishes("bad", "bad.txt", "bad");
    let round = queue.round_where(&mut lander, |tree| !tree.join("bad.txt").exists());
    assert_eq!(round.sent_back, [bad], "the branch passes: {round:?}");
    queue.gh.has_status(&head, GATE, "success");
    let round = queue.round_where(&mut lander, |_| true);
    assert!(round.landed.is_empty(), "{round:?}");
}

#[test]
fn conflicts_github_names_count_where_nothing_settles_them() {
    let queue = Queue::new();
    let mut lander = queue.plain_lander();
    let mut round = || queue.round(&mut lander, &mut || {});
    let (repaired, _) = queue.adds("repaired");
    queue.main_adds("moved");
    assert!(round().did_nothing());
    queue.repairs_adding(repaired, "repaired");
    queue.main_adds("moved again");
    let text = format!("newer\n{}\n", queue.file(LIST));
    let (newer, _) = queue.finishes("newer", LIST, &text);
    let (beside, _) = queue.finishes("beside", "other.txt", "other");
    assert_eq!(round().landed[0].pull_requests, [beside]);
    assert!(round().landed.is_empty(), "{newer} waits");
}

#[test]
fn one_set_apart_holds_nothing_back_in_the_lander_or_the_settler() {
    let (queue, repaired) = Queue::where_the_files_of_one_are_kept_still();
    let clock = || Timestamp::UNIX_EPOCH;
    let mut lander = queue.lander().reads_clock_with(clock);
    let mut settler = queue.settler();
    let (newer, _) = queue.adds("newer");
    let round = queue.round(&mut lander, &mut || {});
    assert!(!round.conflicts.contains_key(&newer), "it is held back");
    queue.repairs_adding(repaired, "repaired");
    let killed_with_it = |asked: &ToGate<'_>| {
        Ok::<_, Error>(if asked.pull_requests.is_empty() {
            Gated::Passed { job: JobId(1) }
        } else {
            let why = String::from("killed for memory");
            Gated::NoVerdict { why }
        })
    };
    let round = lander.round(&mut { killed_with_it }).unwrap();
    assert!(round.without_a_verdict.contains_key(&repaired), "{round:?}");
    let settled = Turn::Settled {
        pull_request: newer,
    };
    assert_eq!(turn(&mut settler, keeps_both), settled);
    let round = queue.round(&mut lander, &mut || {});
    assert_eq!(round.landed[0].pull_requests, [newer]);
}

#[test]
fn closing_the_repaired_one_or_the_limit_lets_those_held_back_land() {
    for closed in [true, false] {
        let (queue, repaired) = Queue::where_one_conflicts_on_two_heads();
        let now = Arc::new(AtomicI64::new(0));
        let reads = Arc::clone(&now);
        let clock = move || Timestamp::from_second(reads.load(Ordering::Relaxed)).unwrap();
        let mut lander = queue.lander().reads_clock_with(clock);
        let mut round = || queue.round(&mut lander, &mut || {});
        round();
        let text = format!("newer\n{}\n", queue.file(LIST));
        let (newer, _) = queue.finishes("newer", LIST, &text);
        let limit = KEPT_STILL_AT_MOST.as_secs();
        now.store(limit - 1, Ordering::Relaxed);
        assert!(round().landed.is_empty());
        if closed {
            std::fs::write(queue.gh.pr(repaired).join("state"), "CLOSED").unwrap();
        } else {
            now.store(limit, Ordering::Relaxed);
        }
        let landed = round().landed;
        assert_eq!(landed[0].pull_requests, [newer], "closed: {closed}");
    }
}

#[test]
fn two_that_both_conflict_twice_land_one_after_the_other() {
    let queue = Queue::new();
    let (first, _) = queue.adds("one");
    let (second, _) = queue.adds("two");
    for moved in ["moved", "moved again"] {
        queue.main_adds(moved);
        assert!(queue.one_round().landed.is_empty());
        queue.repairs_adding(first, "one");
        queue.repairs_adding(second, "two");
    }
    assert_eq!(queue.one_round().landed[0].pull_requests, [first]);
    assert!(queue.one_round().landed.is_empty());
    queue.repairs_adding(second, "two");
    assert_eq!(queue.one_round().landed[0].pull_requests, [second]);
}

#[test]
fn one_that_conflicts_again_with_what_is_under_it_in_the_stack_goes_before_it() {
    let queue = Queue::new();
    let (under, _) = queue.finishes("under", "later.txt", "later");
    queue
        .gh
        .has_status(&queue.gh.head_of(under), GATE, "pending");
    let (twice, _) = queue.adds("twice");
    queue.main_adds("moved");
    assert!(queue.one_round().conflicts.contains_key(&twice));
    queue.repairs_adding(twice, "twice");
    queue.repairs_adding(under, "under");
    let round = queue.one_round();
    assert_eq!(round.landed[0].pull_requests, [twice]);
    assert!(round.conflicts.is_empty(), "{round:?}");
    assert!(queue.one_round().conflicts.contains_key(&under));
}

#[test]
fn no_conflict_of_one_held_back_is_settled_before_the_one_it_waits_for() {
    let queue = Queue::new();
    let (newer, _) = queue.adds("newer");
    queue
        .gh
        .has_status(&queue.gh.head_of(newer), GATE, "pending");
    let repaired = queue.conflicts_on_two_heads("repaired");
    queue
        .gh
        .has_status(&queue.gh.head_of(newer), GATE, "success");
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    queue.round(&mut lander, &mut || {});
    let settled = Turn::Settled {
        pull_request: repaired,
    };
    assert_eq!(turn(&mut settler, keeps_both), settled);
    assert_eq!(turn(&mut settler, keeps_both), Turn::NothingToSettle);
    let round = queue.round(&mut lander, &mut || {});
    assert_eq!(round.landed[0].pull_requests, [repaired]);
    let settled = Turn::Settled {
        pull_request: newer,
    };
    assert_eq!(turn(&mut settler, keeps_both), settled);
}

#[test]
fn a_file_a_resolver_settles_is_not_kept_still() {
    let queue = Queue::new();
    let origin = &queue.harness.origin;
    let resolves = || queue.lander().resolve_with(vec![writes_the_listing()]);
    support::push_elsewhere(origin, LISTING, "old\n");
    let tip = support::remote_head(&queue.harness);
    let listed = support::commits_straight_to(origin, "wf/both", &tip, LISTING, "mine\n");
    let (number, _) = queue.finishes_from(&listed, "both", LIST, "first\nmine\n");
    for moved in ["moved", "moved again"] {
        queue.main_adds(moved);
        support::push_elsewhere(origin, LISTING, &format!("{moved}\n"));
        let round = queue.round(&mut resolves(), &mut || {});
        assert!(round.conflicts[&number].contains(&String::from(LISTING)));
        let tip = support::remote_head(&queue.harness);
        let text = format!("{moved} mine\n");
        support::commits_straight_to(origin, "wf/both", &tip, LISTING, &text);
        let listed = queue.gh.head_of(number);
        let text = format!("{}\nmine\n", queue.file(LIST));
        let head = support::commits_straight_to(origin, "wf/both", &listed, LIST, &text);
        queue.gh.has_status(&head, GATE, "success");
    }
    queue
        .gh
        .has_status(&queue.gh.head_of(number), GATE, "pending");
    let (listing, _) = queue.finishes("listing", LISTING, "newer\n");
    let (list, _) = queue.finishes("list", LIST, "newer\n");
    let round = queue.round(&mut resolves(), &mut || {});
    assert_eq!(round.landed[0].pull_requests, [listing]);
    assert_eq!(queue.gh.state_of(list), "OPEN");
}

#[test]
fn a_conflict_only_in_files_a_resolver_settles_keeps_nothing_still() {
    let queue = Queue::new();
    let origin = &queue.harness.origin;
    let fails = Resolver::writes_again("listing", LISTING, "sh", ["-c", "exit 1"]);
    let mut lander = queue.lander().resolve_with(vec![fails]);
    support::push_elsewhere(origin, LISTING, "old\n");
    let branch = "chat/listed";
    let mut tip = support::remote_head(&queue.harness);
    support::commits_straight_to(origin, branch, &tip, LISTING, "mine\n");
    let handed = queue.gh.opened(branch, "listed");
    let repo = Repo::new(&queue.harness.root);
    for moved in ["moved", "moved again"] {
        lane::hand_over(&queue.gh.shared(), &repo, handed, Timestamp::UNIX_EPOCH)
            .unwrap()
            .unwrap();
        support::push_elsewhere(origin, LISTING, &format!("{moved}\n"));
        let round = queue.round(&mut lander, &mut || {});
        assert_eq!(round.sent_back, [handed], "{round:?}");
        tip = support::remote_head(&queue.harness);
        let text = format!("{moved} mine\n");
        support::commits_straight_to(origin, branch, &tip, LISTING, &text);
    }
    let (newer, _) = queue.finishes("newer", LISTING, "newer\n");
    let round = queue.round(&mut lander, &mut || {});
    assert_eq!(round.landed[0].pull_requests, [newer]);
}

#[test]
fn one_that_shares_no_commit_with_the_branch_stops_no_other_from_landing() {
    for settles in [true, false] {
        let (queue, _) = Queue::where_two_conflicts_with_the_branch();
        let mut settler = queue.settler();
        let mut lander = if settles {
            queue.lander()
        } else {
            queue.plain_lander()
        };
        let mut round = || captured(|| queue.round(&mut lander, &mut || {}));
        round();
        queue.repairs_adding(1, "repaired");
        queue.main_adds("moved again");
        let (_, log) = round();
        assert_eq!(log.named("kept_still.moved")[0]["to"], "kept_still");
        let (old, _) = queue.adds("old");
        let origin = &queue.harness.origin;
        let new_root = support::git(
            origin,
            &["commit-tree", "main^{tree}", "-m", "a new root commit"],
        );
        support::git(origin, &["update-ref", "refs/heads/main", new_root.trim()]);
        let (beside, _) = queue.finishes("beside", "other.txt", "other");
        if settles {
            assert_eq!(turn(&mut settler, keeps_both), Turn::NothingToSettle);
        }
        let (round, log) = round();
        assert_eq!(round.landed[0].pull_requests, [beside], "{settles}");
        assert_eq!(queue.gh.state_of(old), "OPEN");
        let said_of_it = if settles {
            "stack_lander.would_bring_back"
        } else {
            "kept_still.conflicts_not_read"
        };
        let named = log.named(said_of_it);
        let old = old.to_string();
        assert!(named.iter().any(|one| one["pull_request"] == old));
    }
}

#[test]
fn one_from_a_root_of_its_own_is_passed_over_in_the_lander_and_the_settler() {
    let queue = Queue::new();
    let origin = &queue.harness.origin;
    let tree = "main^{tree}";
    let root = support::git(origin, &["commit-tree", tree, "-m", "its own root"]);
    let (own_root, _) = queue.finishes_from(root.trim(), "own-root", LIST, "own\n");
    let (beside, _) = queue.finishes("beside", "other.txt", "other");
    let settled = turn(&mut queue.settler(), keeps_both);
    assert_eq!(settled, Turn::NothingToSettle);
    let (round, log) = captured(|| queue.one_round());
    assert_eq!(round.landed[0].pull_requests, [beside]);
    let named = log.named("stack_lander.shares_no_commit");
    assert_eq!(named[0]["pull_request"], own_root.to_string());
}

const BUILT: usize = 1 << 20;
const REMOVED: &str = "stack_lander.removed_ignored_files";

fn disk_with(free: u64) -> os::Disk {
    let total = 1000 << 30;
    os::Disk { free, total }
}

fn builds_in(tree: &Path) {
    std::fs::create_dir_all(tree.join("target")).unwrap();
    std::fs::write(tree.join("target/built"), vec![7; BUILT]).unwrap();
}

impl Queue {
    fn that_ignores_its_builds() -> Queue {
        let queue = Queue::new();
        support::push_elsewhere(&queue.harness.origin, ".gitignore", "target/\n");
        queue
    }

    fn tree_for_conflicts(&self) -> PathBuf {
        let lander = self.harness.state_dir.join(lane::STACK_LANDER_DIR);
        lander.join(lane::STACK_LANDER_CONFLICTS_TREE)
    }

    fn settler_that_keeps(&self, bytes: usize, free: &Rc<Cell<u64>>) -> ConflictSettler {
        let free = Rc::clone(free);
        let as_it_lands = self
            .plain_lander()
            .most_ignored_bytes(bytes.try_into().unwrap())
            .reads_disk_with(move |_| Ok(disk_with(free.get())))
            .resolve_with(vec![Resolver::writes_again(
                "listing",
                LISTING,
                "sh",
                [
                    "-c",
                    "mkdir -p target && head -c 1048576 /dev/zero > target/written && git ls-files -- 'part-*' > listing.txt",
                ],
            )]);
        ConflictSettler::new(as_it_lands, self.conflicts.clone())
    }
}

#[test]
fn builds_beside_a_settled_conflict_go_past_the_bound_or_on_a_low_disk_once_it_is_settled() {
    let roomy = 500 << 30;
    for (bound, free_after, goes) in [
        (BUILT / 2, roomy, true),
        (BUILT * 4, 1 << 30, true),
        (BUILT * 4, roomy, false),
    ] {
        let queue = Queue::that_ignores_its_builds();
        queue.adds("two");
        support::push_elsewhere(&queue.harness.origin, LIST, "first\none\n");
        let free = Rc::new(Cell::new(roomy));
        let mut settler = queue.settler_that_keeps(bound, &free);
        let target = queue.tree_for_conflicts().join("target");
        let ((), capture) = captured(|| {
            let settled = turn(&mut settler, |asked| {
                builds_in(asked.tree);
                keeps_both(asked)
            });
            assert_eq!(settled, Turn::Settled { pull_request: 1 });
            assert!(target.join("built").exists());
            free.set(free_after);
            assert_eq!(turn(&mut settler, keeps_both), Turn::NothingToSettle);
        });
        assert_eq!(target.exists(), !goes, "{bound} {free_after}");
        let removals = capture.named(REMOVED);
        assert_eq!(removals.len(), usize::from(goes));
        for removal in removals {
            assert_eq!(removal["tree"], lane::STACK_LANDER_CONFLICTS_TREE);
        }
    }
}

#[test]
fn a_low_disk_loses_the_builds_before_a_conflict_is_settled_and_nothing_of_the_merge() {
    let queue = Queue::that_ignores_its_builds();
    queue.adds("two");
    support::push_elsewhere(&queue.harness.origin, LIST, "first\none\n");
    let free = Rc::new(Cell::new(500 << 30));
    let mut settler = queue.settler_that_keeps(BUILT * 4, &free);
    let settled = settler.turn(&mut |asked: &ToSettle<'_>| {
        builds_in(asked.tree);
        std::fs::write(asked.tree.join("new.txt"), "uncommitted").unwrap();
        let left = || {
            let status = support::git(asked.tree, &["status", "--porcelain"]);
            (status, std::fs::read(asked.tree.join(LIST)).unwrap())
        };
        let before = left();
        (asked.free_a_low_disk_before_the_start)();
        assert!(asked.tree.join("target").exists(), "the disk has room");
        free.set(1 << 30);
        (asked.free_a_low_disk_before_the_start)();
        assert!(!asked.tree.join("target").exists());
        assert_eq!(left(), before);
        std::fs::remove_file(asked.tree.join("new.txt")).unwrap();
        Ok::<_, Error>(keeps_both(asked))
    });
    assert_eq!(settled.unwrap(), Turn::Settled { pull_request: 1 });
}

#[test]
fn what_a_command_builds_to_write_a_file_again_counts_with_no_conflict_to_settle() {
    let queue = Queue::that_ignores_its_builds();
    support::push_elsewhere(&queue.harness.origin, LISTING, "none\n");
    let from = support::remote_head(&queue.harness);
    let origin = &queue.harness.origin;
    let part = support::commits_straight_to(origin, "wf/one", &from, "part-one", "one");
    let head = support::commits_straight_to(origin, "wf/one", &part, LISTING, "part-one\n");
    queue.gh.has_status(&head, GATE, "success");
    queue.gh.opened("wf/one", "one");
    support::push_elsewhere(origin, "part-main", "main");
    support::push_elsewhere(origin, LISTING, "part-main\n");
    let mut settler = queue.settler_that_keeps(BUILT / 2, &Rc::new(Cell::new(500 << 30)));
    let target = queue.tree_for_conflicts().join("target");
    assert_eq!(turn(&mut settler, keeps_both), Turn::NothingToSettle);
    assert!(target.join("written").exists());
    assert_eq!(turn(&mut settler, keeps_both), Turn::NothingToSettle);
    assert!(!target.exists());
}

fn passed() -> Gated {
    Gated::Passed { job: JobId(1) }
}

fn fails_by(failed_tests: &[&str]) -> Gated {
    Gated::Failed {
        why: String::from("exit code 101"),
        output: String::from("red"),
        failed_tests: failed_tests.iter().map(ToString::to_string).collect(),
    }
}

fn never_asked(asked: &ToSettle<'_>) -> Settling {
    panic!("#{} is settled onto {}", asked.pull_request, asked.onto)
}

impl Queue {
    fn turns_ready(&self, number: u64, gate: &str) {
        self.gh.has_status(&self.gh.head_of(number), GATE, gate);
    }

    fn where_one_not_ready_conflicts_with_the_branch() -> (Queue, u64) {
        let (queue, _) = Queue::where_two_conflicts_with_the_branch();
        queue.turns_ready(1, "pending");
        (queue, 1)
    }

    fn conflicts_with_what_is_settled(&self, name: &str) -> u64 {
        self.finishes(name, LIST, &format!("first\nmoved by {name}\n"))
            .0
    }
}

#[test]
fn a_settled_conflict_outlasts_the_check_of_one_alone_and_is_in_the_next_stack() {
    let (queue, settled) = Queue::where_one_not_ready_conflicts_with_the_branch();
    let alone = queue.conflicts_with_what_is_settled("alone");
    let [third, fourth] = ["third", "fourth"].map(|name| queue.finishes_beside(name));
    let mut lander = queue.lander().sorts_by_named_tests(true);
    let mut settler = queue.settler();
    let mut turns = Vec::new();
    let (round, log) = captured(|| {
        lander.round(&mut |asked: &ToGate<'_>| {
            let on = asked.pull_requests;
            let others_landed = queue.landed() == [third, fourth];
            Ok::<_, Error>(match asked.check {
                StackGate::NamedTests if on == [alone] && others_landed => {
                    turns.push(turn(&mut settler, never_asked));
                    passed()
                }
                StackGate::Full if on == [alone] => Gated::Stopped {
                    why: String::from("the lander is stopped"),
                },
                _ if on.contains(&alone) => fails_by(&["breaks"]),
                StackGate::Full if on == [third, fourth] => {
                    queue.turns_ready(settled, "success");
                    turns.push(turn(&mut settler, keeps_both));
                    passed()
                }
                _ => passed(),
            })
        })
    });
    let round = round.unwrap();
    assert_eq!(round.landed[0].pull_requests, [third, fourth], "{round:?}");
    let pull_request = settled;
    assert_eq!(
        turns,
        [Turn::Settled { pull_request }, Turn::NothingToSettle]
    );
    let lost = log.named("stack_lander.settled_conflict_no_longer_fits");
    assert!(lost.is_empty(), "{lost:?}");
    let round = queue.round(&mut lander, &mut || {});
    assert_eq!(round.landed[0].pull_requests, [settled], "{round:?}");
}

#[test]
fn the_halves_of_a_stack_that_failed_start_no_settlement_and_the_stack_after_them_does() {
    let (queue, late) = Queue::where_one_not_ready_conflicts_with_the_branch();
    let halves = ["left", "right"].map(|name| queue.finishes_beside(name));
    let mut lander = queue.lander();
    let mut settler = queue.settler();
    let mut looked_during = Vec::new();
    lander
        .round(&mut |asked: &ToGate<'_>| {
            Ok::<_, Error>(match asked.pull_requests {
                on if on == halves => fails_by(&[]),
                on => {
                    queue.turns_ready(late, "success");
                    let ended = turn(&mut settler, never_asked);
                    assert_eq!(ended, Turn::NothingToSettle);
                    looked_during.push(on.to_vec());
                    passed()
                }
            })
        })
        .unwrap();
    assert_eq!(looked_during, halves.map(|half| vec![half]));
    let settled = Turn::Settled { pull_request: late };
    assert_eq!(turn(&mut settler, keeps_both), settled);
}

#[test]
fn a_newer_settlement_stands_beside_the_one_onto_the_branch_also_while_its_checks_run_again() {
    let (queue, twice) = Queue::where_one_not_ready_conflicts_with_the_branch();
    queue.turns_ready(twice, "success");
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    let settled = Turn::Settled {
        pull_request: twice,
    };
    assert_eq!(turn(&mut settler, keeps_both), settled);
    queue.turns_ready(twice, "pending");
    assert_eq!(turn(&mut settler, never_asked), Turn::NothingToSettle);
    let fails = queue.conflicts_with_what_is_settled("fails");
    let mut settled_again = None;
    let round = lander
        .round(&mut |asked: &ToGate<'_>| {
            Ok::<_, Error>(if asked.pull_requests == [fails] {
                settled_again.get_or_insert_with(|| {
                    queue.turns_ready(twice, "success");
                    turn(&mut settler, keeps_both)
                });
                fails_by(&[])
            } else {
                passed()
            })
        })
        .unwrap();
    assert_eq!(round.sent_back, [fails], "{round:?}");
    assert_eq!(settled_again, Some(settled));
    let round = queue.round(&mut lander, &mut || {});
    assert_eq!(round.landed[0].pull_requests, [twice], "{round:?}");
}

fn merges_with_a_base_get_only_commits_as_git_before_2_45_needs(log: &support::Capture) {
    let mut merges = log.named("git.run");
    merges.retain(|run| run["args"].starts_with("merge-tree --write-tree --merge-base="));
    assert!(!merges.is_empty());
    for merge in &merges {
        let (_, given) = merge["args"].split_once("--merge-base=").unwrap();
        for given in given.split(' ') {
            let kind = support::git(Path::new(&merge["dir"]), &["cat-file", "-t", given]);
            assert_eq!(kind, "commit", "{given} in {merge:?}: make a commit of it");
        }
    }
}

#[test]
fn a_settlement_is_kept_when_the_branch_moves_and_forgotten_once_it_conflicts_with_the_branch() {
    let (queue, _) = Queue::where_two_conflicts_with_the_branch();
    let above = queue.conflicts_with_what_is_settled("above");
    let mut settler = queue.settler();
    for pull_request in [1, above] {
        let settled = Turn::Settled { pull_request };
        assert_eq!(turn(&mut settler, keeps_both), settled);
    }
    let before = support::remote_head(&queue.harness);
    support::push_elsewhere(&queue.harness.origin, "other.txt", "other");
    let (kept, log) = captured(|| turn(&mut settler, never_asked));
    assert_eq!(kept, Turn::NothingToSettle);
    merges_with_a_base_get_only_commits_as_git_before_2_45_needs(&log);
    support::push_elsewhere(&queue.harness.origin, LIST, "all else\n");
    let interrupted = |_: &ToSettle<'_>| Settling::Interrupted { why: String::new() };
    let (_, log) = captured(|| turn(&mut settler, interrupted));
    let forgotten = log.named("stack_lander.settled_conflict_no_longer_fits");
    let numbers: Vec<_> = forgotten.iter().map(|one| &one["pull_request"]).collect();
    assert_eq!(numbers, [&above.to_string(), "1"], "{forgotten:?}");
    assert_eq!(forgotten[1]["settled_onto"], before);
    for one in &forgotten {
        assert_eq!(one["why"], "the branch holds what conflicts with it");
    }
}

#[test]
fn one_lands_as_it_was_settled_before_while_it_is_settled_onto_another_stack() {
    let (queue, twice) = Queue::where_one_not_ready_conflicts_with_the_branch();
    queue.turns_ready(twice, "success");
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    turn(&mut settler, keeps_both);
    queue.turns_ready(twice, "pending");
    queue.conflicts_with_what_is_settled("stopped");
    lander
        .round(&mut |_: &ToGate<'_>| Ok::<_, Error>(Gated::Stopped { why: String::new() }))
        .unwrap();
    queue.turns_ready(twice, "success");
    let (settled, log) = captured(|| {
        settler.turn(&mut |asked: &ToSettle<'_>| {
            let round = queue.round(&mut lander, &mut || {});
            assert_eq!(round.landed[0].pull_requests, [twice], "{round:?}");
            Ok::<_, Error>(keeps_both(asked))
        })
    });
    let pull_request = twice;
    assert_eq!(settled.unwrap(), Turn::Settled { pull_request });
    assert!(log.named("conflict.illegal").is_empty());
}

#[test]
fn one_settled_onto_a_stack_lands_as_settled_after_the_members_landed_one_by_one() {
    let (queue, _) = Queue::where_two_conflicts_with_the_branch();
    let second = queue.conflicts_with_what_is_settled("second");
    let pull_request = queue.conflicts_with_what_is_settled("both");
    queue.turns_ready(pull_request, "pending");
    let (mut lander, mut settler) = (queue.lander(), queue.settler());
    for pull_request in [1, second] {
        let settled = Turn::Settled { pull_request };
        assert_eq!(turn(&mut settler, keeps_both), settled);
    }
    let mut looked = false;
    let (_, log) = captured(|| {
        lander
            .round(&mut |asked: &ToGate<'_>| {
                if asked.pull_requests == [1, second] {
                    queue.turns_ready(pull_request, "success");
                    let settled = Turn::Settled { pull_request };
                    assert_eq!(turn(&mut settler, keeps_both), settled);
                    return Ok::<_, Error>(fails_by(&[]));
                }
                if asked.pull_requests == [second] {
                    assert_eq!(queue.landed(), [1]);
                    assert_eq!(turn(&mut settler, never_asked), Turn::NothingToSettle);
                    looked = true;
                }
                Ok(passed())
            })
            .unwrap();
    });
    assert!(looked);
    let lost = log.named("stack_lander.settled_conflict_no_longer_fits");
    assert!(lost.is_empty(), "{lost:?}");
    assert_eq!(queue.landed(), [1, second]);
    queue.round(&mut lander, &mut || {});
    assert_eq!(queue.landed(), [1, second, pull_request]);
}
