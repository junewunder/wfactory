#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use jobs::JobId;
use lane::{Cx, Gated, Mode, Outcome, Repo, STACK_FINDINGS, StackLander, Stop, ToGate};
use machines::unit::State;
use pull_requests::{
    EVERY, FAILED_TEST, GATE_STATUS, Lane, PASSED_TEST, add, merges_called, passes_the_gate,
    stack_lander_round, stacked, stacks, stuck_on, unit,
};
use serde_json::Value;
use support::fake_gh::FakeGh;
use support::{Harness, SessionPlan, prompt_of, starts_of};
use tracker::{Cause, Unit, UnitId};

const LIMIT: u32 = 2;
const OWN_ROUNDS: u32 = 3;

fn stacked_within_a_limit(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    cx.limit_moved_base_rounds(LIMIT);
    stacked(cx, unit)
}

struct Landing<'h> {
    harness: &'h Harness,
    gh: &'h FakeGh,
    lane: Lane<'h>,
    id: UnitId,
    repairs: u32,
    moves: u32,
}

impl<'h> Landing<'h> {
    fn waits(harness: &'h Harness, gh: &'h FakeGh, program: lane::Program) -> Landing<'h> {
        stacks(harness, gh);
        let lane = Lane {
            owner_program: program,
            ..Lane::new(harness, gh)
        };
        let id = add(harness, "owner");
        harness.plan(SessionPlan::done("hello, world"));
        lane.work(Mode::Once);
        let landing = Landing {
            harness,
            gh,
            lane,
            id,
            repairs: 0,
            moves: 0,
        };
        landing.waits_after_repairs(0);
        landing
    }

    fn waits_after_repairs(&self, repairs: u32) {
        let unit = unit(self.harness, self.id);
        assert_eq!((unit.state, unit.attempt), (State::Waiting, 1));
        assert_eq!(self.sessions(), 1 + repairs as usize);
    }

    fn sessions(&self) -> usize {
        starts_of(self.harness, "claude").len()
    }

    fn the_base_moves(&mut self) {
        self.moves += 1;
        let landed = format!("change {}", self.moves);
        support::push_elsewhere(&self.harness.origin, "other.txt", &landed);
    }

    fn fails_onto_the_base(&self) {
        passes_the_gate(self.gh);
        let failure = format!("the suite failed beside change {}", self.moves);
        let round = StackLander::new(
            self.gh.shared(),
            Repo::new(&self.harness.root),
            &self.harness.state_dir,
            GATE_STATUS,
        )
        .round(&mut |asked: &ToGate<'_>| {
            Ok::<_, lane::Error>(if asked.pull_requests.is_empty() {
                Gated::Passed { job: JobId(1) }
            } else {
                Gated::Failed {
                    why: String::from("exit code 1"),
                    output: failure.clone(),
                    failed_tests: Vec::new(),
                }
            })
        })
        .unwrap();
        assert_eq!(round.sent_back, [1], "{round:?}");
    }

    fn goes_on(&self) -> Result<Outcome, Stop> {
        self.harness.clock.advance(EVERY);
        self.lane.work(Mode::Once).pop().unwrap().ended
    }

    fn is_repaired(&mut self) {
        self.repairs += 1;
        let repair = format!("repair {}", self.repairs);
        self.harness.plan(SessionPlan::writes("notes.txt", &repair));
        let ended = self.goes_on();
        assert!(matches!(ended, Err(Stop::Suspended { .. })), "{ended:?}");
        self.waits_after_repairs(self.repairs);
    }

    fn is_repaired_on_a_moved_base(&mut self, times: u32) {
        for _ in 0..times {
            self.the_base_moves();
            self.fails_onto_the_base();
            self.is_repaired();
            let prompt = prompt_of(starts_of(self.harness, "claude").last().unwrap());
            assert!(prompt.contains(STACK_FINDINGS), "{prompt}");
        }
    }

    fn sticks(&self, cause: &Cause) -> String {
        let ended = self.goes_on();
        let Ok(Outcome::Cant { why }) = ended else {
            panic!("{ended:?}");
        };
        assert_eq!(unit(self.harness, self.id).state, State::Stuck);
        assert_eq!(&stuck_on(self.harness, self.id), cause);
        assert_eq!(self.sessions(), 1 + self.repairs as usize);
        why
    }

    fn lands(&self) {
        passes_the_gate(self.gh);
        let round = stack_lander_round(self.harness, self.gh);
        assert_eq!(round.landed[0].pull_requests, [1], "{round:?}");
        let ended = self.goes_on();
        let Ok(Outcome::Landed(landed)) = &ended else {
            panic!("{ended:?}");
        };
        assert_eq!(landed.commit(), self.gh.merge_commit(1));
        let unit = unit(self.harness, self.id);
        assert_eq!((unit.state, unit.attempt), (State::Done, 1));
        assert_eq!(merges_called(self.gh), Vec::<String>::new());
    }
}

#[test]
fn a_change_that_failed_three_times_on_a_moved_branch_is_repaired_a_fourth_time_and_lands() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let mut landing = Landing::waits(&harness, &gh, stacked);
    landing.is_repaired_on_a_moved_base(OWN_ROUNDS + 1);
    landing.the_base_moves();
    landing.lands();
}

#[test]
fn a_branch_that_keeps_moving_sticks_the_unit_at_its_own_limit_and_says_what_failed_last() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let mut landing = Landing::waits(&harness, &gh, stacked_within_a_limit);
    landing.is_repaired_on_a_moved_base(LIMIT);
    landing.the_base_moves();
    landing.fails_onto_the_base();
    let why = landing.sticks(&Cause::MovedBaseRounds);
    for says in [
        "main kept moving under pull request https://github.test/o/r/pull/1",
        &format!("after {LIMIT} repairs"),
        &format!("the suite failed beside change {}", LIMIT + 1),
    ] {
        assert!(why.contains(says), "{says}: {why}");
    }
}

#[test]
fn a_change_that_fails_again_on_the_branch_commit_it_was_repaired_on_uses_up_its_own_repairs() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let mut landing = Landing::waits(&harness, &gh, stacked);
    landing.is_repaired_on_a_moved_base(1);
    for _ in 0..OWN_ROUNDS {
        landing.fails_onto_the_base();
        landing.is_repaired();
    }
    landing.fails_onto_the_base();
    let why = landing.sticks(&Cause::FixRounds);
    assert!(why.contains("still needs fixing after 3 rounds"), "{why}");
}

#[test]
fn a_branch_that_moves_only_after_the_failure_does_not_make_it_a_failure_on_a_moved_branch() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let mut landing = Landing::waits(&harness, &gh, stacked);
    for _ in 0..OWN_ROUNDS {
        landing.fails_onto_the_base();
        landing.the_base_moves();
        landing.is_repaired();
    }
    landing.fails_onto_the_base();
    landing.the_base_moves();
    landing.sticks(&Cause::FixRounds);
}

#[test]
fn failures_of_its_own_checks_still_end_a_unit_whose_branch_moved_before() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let mut landing = Landing::waits(&harness, &gh, stacked);
    landing.is_repaired_on_a_moved_base(1);
    for _ in 0..OWN_ROUNDS {
        gh.checks_on_head(1, FAILED_TEST);
        landing.is_repaired();
    }
    gh.checks_on_head(1, FAILED_TEST);
    landing.sticks(&Cause::FixRounds);
}

#[test]
fn a_check_of_its_own_that_fails_beside_the_stack_landers_counts_as_its_own() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let mut landing = Landing::waits(&harness, &gh, stacked);
    for _ in 0..OWN_ROUNDS {
        landing.the_base_moves();
        gh.checks_on_head(1, PASSED_TEST);
        landing.fails_onto_the_base();
        gh.checks_on_head(1, FAILED_TEST);
        landing.is_repaired();
    }
    gh.checks_on_head(1, FAILED_TEST);
    landing.sticks(&Cause::FixRounds);
}

fn without_the_moved_base(value: &mut Value) -> u32 {
    match value {
        Value::Object(fields) => {
            let dropped = u32::from(fields.remove("moved_base").is_some());
            dropped + fields.values_mut().map(without_the_moved_base).sum::<u32>()
        }
        Value::Array(items) => items.iter_mut().map(without_the_moved_base).sum(),
        Value::String(text) => {
            let Ok(mut held @ Value::Object(_)) = serde_json::from_str(text) else {
                return 0;
            };
            let dropped = without_the_moved_base(&mut held);
            if dropped > 0 {
                *text = held.to_string();
            }
            dropped
        }
        _ => 0,
    }
}

fn as_a_build_before_moved_bases_journaled_it(harness: &Harness) -> u32 {
    let sql = harness.sql();
    sql.execute_batch("DROP TRIGGER effect_ends_once").unwrap();
    let mut dropped = 0;
    for column in ["input", "result"] {
        let held: Vec<(i64, String)> = sql
            .prepare(&format!(
                "SELECT id, {column} FROM effect WHERE {column} LIKE '%moved_base%'"
            ))
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for (id, text) in held {
            let mut value = serde_json::from_str(&text).unwrap();
            dropped += without_the_moved_base(&mut value);
            sql.execute(
                &format!("UPDATE effect SET {column} = ?1 WHERE id = ?2"),
                (value.to_string(), id),
            )
            .unwrap();
        }
    }
    dropped
}

#[test]
fn an_attempt_an_older_build_repaired_on_a_moved_branch_replays_and_goes_on_to_land() {
    let harness = Harness::new();
    let gh = FakeGh::new(&harness);
    let mut landing = Landing::waits(&harness, &gh, stacked);
    landing.is_repaired_on_a_moved_base(OWN_ROUNDS);
    let told_and_found = 2 * OWN_ROUNDS;
    assert_eq!(
        as_a_build_before_moved_bases_journaled_it(&harness),
        told_and_found
    );
    landing.lane.build = support::next_build();
    landing.is_repaired_on_a_moved_base(1);
    landing.lands();
}
