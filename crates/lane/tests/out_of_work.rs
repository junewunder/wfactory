#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/pull_requests.rs"]
mod pull_requests;
mod support;

use std::time::Duration;

use jiff::SignedDuration;
use jobs::Request;
use lane::{Clock, Issues, Keeper, Kept, LaneKind, Member, Mode, Programs, TakeFailed};
use machines::unit::State;
use os::Observed;
use pull_requests::{EVERY, PASSED_TEST, add, factory_merges, owner_merges, unit};
use support::fake_gh::FakeGh;
use support::{Harness, SessionPlan, exited};
use tracker::{Probe, Probes, Run, Runs, UnitId, Up};

const RUNNING_TEST: &str =
    r#"[{"__typename":"CheckRun","name":"test","status":"IN_PROGRESS","conclusion":""}]"#;
const MINUTE: SignedDuration = SignedDuration::from_mins(1);
const HOURS: u32 = 180;
const LOOKED_AT_EACH_MINUTE: u32 = 30;
const THEN_EVERY: u32 = 10;
const NOT_FOR_LANES: &str = "not for lanes";

fn looks_within(minutes: u32) -> impl Iterator<Item = SignedDuration> {
    let each_minute = minutes.min(LOOKED_AT_EACH_MINUTE);
    let later = (minutes - each_minute).div_ceil(THEN_EVERY);
    (0..each_minute)
        .map(|_| MINUTE)
        .chain((0..later).map(|_| MINUTE * THEN_EVERY as i32))
}

struct Factory {
    harness: Harness,
    gh: FakeGh,
    probes: Vec<Probe>,
    lists_issues: bool,
    run: Run,
}

impl Factory {
    fn up(until_empty: Option<bool>) -> Factory {
        let harness = Harness::new();
        harness.os.on_stop(|_| Some(exited(0)));
        for member in ["member lane-1", "member lander"] {
            harness.check_ends(
                member,
                vec![Observed::Running {
                    pid: 7,
                    memory_in_use: None,
                }],
            );
        }
        let gh = FakeGh::new(&harness);
        let up = Up {
            lanes: Some(1),
            until_empty,
            ..Up::default()
        };
        let run = Runs::new(&mut harness.store())
            .up(&up, harness.clock.now())
            .unwrap()
            .run;
        let repo = lane::Repo::new(&harness.root);
        Factory {
            probes: lane::pull_request_probes(&gh.shared(), &repo, EVERY),
            harness,
            gh,
            lists_issues: false,
            run,
        }
    }

    fn keep(&self) -> Kept {
        let (dir, output_dir) = (
            self.harness.root.clone(),
            self.harness.state_dir.join(lane::JOBS_DIR),
        );
        let launch = move |member: Member, _: &Run| Request {
            merge_check: false,
            sandbox: None,
            command: vec![String::from("member"), member.to_string()],
            dir: dir.clone(),
            env: Default::default(),
            output_dir: output_dir.clone(),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            stop_timeout: Duration::from_secs(1),
            time_limit: None,
            tag: None,
        };
        Keeper::new(
            &mut self.harness.store(),
            &*self.harness.os,
            &*self.harness.clock,
            &launch,
            support::first_build(),
            &support::installed_first_build,
        )
        .keep(&mut || Ok(()))
        .unwrap()
    }

    fn lane_works(&self) {
        let clock = self.harness.clock.clone();
        Probes::new(&mut self.harness.store())
            .run_due(&self.probes, &|| clock.now())
            .unwrap();
        let mut store = self.harness.store();
        let mut setup = self.harness.setup(&mut store, &self.harness.worker);
        setup.settings.holder = String::from("lane-1");
        setup.settings.run = Some(self.run.id);
        setup.settings.gh = self.gh.shared();
        setup.settings.probes = self.probes.iter().map(|probe| probe.name.clone()).collect();
        if self.lists_issues {
            let gh = self.gh.shared();
            setup.kind = Some(LaneKind::new("issues", move |take| {
                let issues = Issues::new(&gh, take.checkout(), "o/r");
                let listed = issues.list("").map_err(TakeFailed::from)?;
                issues.take_first(
                    take,
                    listed
                        .iter()
                        .filter(|issue| issue.title != NOT_FOR_LANES)
                        .map(|issue| issues.outside(issue, "issue")),
                )
            }));
        }
        lane::work(
            &mut setup,
            &Programs::new()
                .with("owner", owner_merges)
                .with("factory", factory_merges),
            Mode::WithoutWaiting,
        )
        .unwrap();
    }

    fn out_of_work(&self) -> bool {
        Runs::new(&mut self.harness.store())
            .get(self.run.id)
            .unwrap()
            .out_of_work_at
            .is_some()
    }

    fn run_now(&self) -> Run {
        Runs::new(&mut self.harness.store())
            .get(self.run.id)
            .unwrap()
    }

    fn down_once_landed(&self) {
        Runs::new(&mut self.harness.store())
            .finish(None, self.harness.clock.now())
            .unwrap();
    }

    fn lane_stops(&self) {
        let mut store = self.harness.store();
        let lane = jobs::Jobs::new(&mut store, &*self.harness.os)
            .list(None)
            .unwrap()
            .into_iter()
            .rfind(|job| job.spec.command.last().is_some_and(|word| word == "lane-1"))
            .unwrap();
        self.harness.os.set(&lane.name, exited(0));
    }

    fn closes_within(&self, minutes: u32) -> bool {
        for until_the_next_look in looks_within(minutes) {
            if self.keep() == Kept::Closed(self.run.id) {
                return true;
            }
            self.lane_works();
            if self.out_of_work() || self.run_now().finished() {
                self.lane_stops();
            }
            self.harness.clock.advance(until_the_next_look);
        }
        false
    }

    fn state_of(&self, id: UnitId) -> State {
        unit(&self.harness, id).state
    }

    fn says_it_ended(&self) -> String {
        tracker::news(
            &self.harness.sql(),
            tracker::Cursor::START,
            self.harness.clock.now() + MINUTE,
            lane::USAGE_LIMIT_ENDED,
        )
        .unwrap()
        .items
        .into_iter()
        .filter(|item| item.kind == tracker::NewsKind::RunEnded)
        .map(|item| item.says)
        .collect()
    }
}

fn lists(factory: &Factory, said: &str) {
    std::fs::write(factory.gh.state.join("issues"), said).unwrap();
}

#[test]
fn a_run_with_two_units_lands_both_and_ends_without_down() {
    let factory = Factory::up(Some(true));
    std::fs::write(factory.gh.state.join("checks"), PASSED_TEST).unwrap();
    let units = [(); 2].map(|()| add(&factory.harness, "factory"));
    factory.harness.plan(SessionPlan::done("hello, world"));
    factory
        .harness
        .plan(SessionPlan::writes("notes.txt", "said hello"));
    let closed = factory.closes_within(HOURS);
    let settled = units.map(|id| unit(&factory.harness, id));
    assert_eq!(
        settled.each_ref().map(|unit| unit.state),
        [State::Done; 2],
        "{settled:?}"
    );
    assert!(closed);
    let says = factory.says_it_ended();
    assert!(says.contains("ran out of work and ended"), "{says}");
}

#[test]
fn without_the_option_a_run_with_an_empty_queue_stays_up() {
    for told in [None, Some(false)] {
        assert!(!Factory::up(told).closes_within(HOURS), "{told:?}");
    }
}

#[test]
fn a_pull_request_that_waits_for_a_check_keeps_the_run_open_until_it_lands() {
    let factory = Factory::up(Some(true));
    std::fs::write(factory.gh.state.join("checks"), RUNNING_TEST).unwrap();
    let id = add(&factory.harness, "factory");
    factory.harness.plan(SessionPlan::done("hello, world"));
    assert!(!factory.closes_within(HOURS));
    assert!(!factory.out_of_work());
    assert_eq!(factory.state_of(id), State::Waiting);
    factory.gh.checks_on_head(1, PASSED_TEST);
    assert!(factory.closes_within(HOURS));
    assert_eq!(factory.state_of(id), State::Done);
}

#[test]
fn a_pull_request_in_githubs_merge_queue_keeps_the_run_open_until_it_leaves_the_queue() {
    for lands in [true, false] {
        let factory = Factory::up(Some(true));
        std::fs::write(factory.gh.state.join("checks"), PASSED_TEST).unwrap();
        std::fs::write(factory.gh.state.join("queue_merge"), "").unwrap();
        let id = add(&factory.harness, "factory");
        factory.harness.plan(SessionPlan::done("hello, world"));
        assert!(!factory.closes_within(30));
        assert!(!factory.out_of_work());
        assert_eq!(factory.state_of(id), State::Waiting);
        let queued = factory.gh.pr(1).join("queued");
        assert!(queued.exists());
        std::fs::remove_file(queued).unwrap();
        if lands {
            factory.gh.owner_merges(1, "--squash");
        }
        assert!(factory.closes_within(30));
        let ends_as = if lands { State::Done } else { State::Waiting };
        assert_eq!(factory.state_of(id), ends_as);
    }
}

#[test]
fn a_pull_request_the_owner_merges_keeps_the_run_open_only_while_its_checks_run() {
    let factory = Factory::up(Some(true));
    std::fs::write(factory.gh.state.join("checks"), RUNNING_TEST).unwrap();
    let id = add(&factory.harness, "owner");
    factory.harness.plan(SessionPlan::done("hello, world"));
    assert!(!factory.closes_within(30));
    assert!(!factory.out_of_work());
    factory.gh.checks_on_head(1, PASSED_TEST);
    assert!(factory.closes_within(15), "no grace period for the owner");
    assert_eq!(factory.state_of(id), State::Waiting);
}

const CANCELLED_TEST: &str =
    r#"[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"CANCELLED"}]"#;
const HELD_TEST: &str = r#"[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"ACTION_REQUIRED"}]"#;

#[test]
fn a_pull_request_the_factory_merges_does_not_hold_the_run_once_only_a_person_can_move_it() {
    for (decision, checks, waits_for) in [
        (
            "REVIEW_REQUIRED",
            PASSED_TEST,
            "waits for an approving review by ada",
        ),
        ("", CANCELLED_TEST, "has to be started again"),
        ("", HELD_TEST, "waits until a person approves it"),
    ] {
        let factory = Factory::up(Some(true));
        std::fs::write(factory.gh.state.join("checks"), RUNNING_TEST).unwrap();
        let id = add(&factory.harness, "factory");
        factory.harness.plan(SessionPlan::done("hello, world"));
        factory.lane_works();
        factory.gh.decides_on_reviews(1, decision);
        factory.gh.asks_for_reviews_by(1, "ada", "o/keepers");
        assert!(!factory.closes_within(30), "a check runs: {waits_for}");
        factory.gh.checks_on_head(1, checks);
        std::fs::write(factory.gh.pr(1).join("mergeable"), "UNKNOWN").unwrap();
        assert!(!factory.closes_within(30), "it may conflict: {waits_for}");
        std::fs::write(factory.gh.pr(1).join("mergeable"), "MERGEABLE").unwrap();
        assert!(factory.closes_within(15), "{waits_for}");
        assert_eq!(factory.state_of(id), State::Waiting);
        let says = factory.says_it_ended();
        let names = format!("1 waiting: \"fix the greeting\" (unit {id}) waits on");
        assert!(
            says.contains("ran out of work and ended")
                && says.contains(&names)
                && says.contains(waits_for),
            "{says}"
        );
    }
}

#[test]
fn a_unit_left_waiting_on_the_owner_does_not_hold_the_run_and_news_names_it() {
    let factory = Factory::up(Some(true));
    let id = add(&factory.harness, "owner");
    factory.harness.plan(SessionPlan::done("hello, world"));
    assert!(factory.closes_within(15), "no grace period for the owner");
    assert_eq!(factory.state_of(id), State::Waiting);
    let says = factory.says_it_ended();
    let names = format!("1 waiting: \"fix the greeting\" (unit {id}) waits on");
    assert!(
        says.contains("ran out of work and ended") && says.contains(&names),
        "{says}"
    );
}

#[test]
fn a_listing_that_fails_or_is_cut_short_is_not_an_empty_queue() {
    let full_page_of_others: Vec<serde_json::Value> = (1..=100)
        .map(|number| {
            serde_json::json!({
                "number": number,
                "title": NOT_FOR_LANES,
                "body": "",
                "state": "OPEN",
                "url": format!("https://github.test/o/r/issues/{number}"),
                "labels": [],
                "assignees": [],
                "createdAt": "2026-12-01T00:00:00Z",
            })
        })
        .collect();
    let cut_short = serde_json::to_string(&full_page_of_others).unwrap();
    for said in ["[", cut_short.as_str()] {
        let mut factory = Factory::up(Some(true));
        factory.lists_issues = true;
        lists(&factory, said);
        assert!(!factory.closes_within(30), "{said:.40}");
        lists(&factory, "[]");
        assert!(factory.closes_within(30), "{said:.40}");
    }
}

#[test]
fn down_once_landed_ends_the_run_after_a_session_and_a_pull_request_landed_and_not_before() {
    let factory = Factory::up(None);
    std::fs::write(factory.gh.state.join("checks"), RUNNING_TEST).unwrap();
    let waits = add(&factory.harness, "factory");
    factory.harness.plan(SessionPlan::done("hello, world"));
    factory.lane_works();
    assert_eq!(factory.state_of(waits), State::Waiting);
    let worked = add(&factory.harness, "factory");
    let day = SignedDuration::from_hours(24);
    tracker::Tracker::new(&mut factory.harness.store())
        .claim("lane-1", day, factory.harness.clock.now())
        .unwrap()
        .unwrap();
    let never_started = add(&factory.harness, "factory");
    factory.down_once_landed();
    for until_the_next_look in looks_within(HOURS) {
        assert_eq!(factory.keep(), Kept::Keeping(factory.run.id));
        factory.harness.clock.advance(until_the_next_look);
    }
    assert_eq!(factory.state_of(worked), State::Claimed);
    factory
        .harness
        .plan(SessionPlan::writes("notes.txt", "said hello"));
    factory.harness.plan(SessionPlan::done("hello, world"));
    factory.gh.checks_on_head(1, PASSED_TEST);
    assert!(
        !factory.closes_within(HOURS),
        "the second pull request still waits on its checks"
    );
    assert!(!factory.run_now().finished());
    assert_eq!(factory.state_of(waits), State::Done);
    factory.gh.checks_on_head(2, PASSED_TEST);
    assert!(factory.closes_within(15), "it ends without a grace period");
    let states = [waits, worked, never_started].map(|id| factory.state_of(id));
    assert_eq!(states, [State::Done, State::Done, State::Queued]);
    let says = factory.says_it_ended();
    assert!(
        says.contains("finished what was in flight and ended"),
        "{says}"
    );
}

#[test]
fn down_once_landed_leaves_a_unit_that_waits_on_the_owner_waiting_and_news_names_it() {
    let factory = Factory::up(None);
    let id = add(&factory.harness, "owner");
    factory.harness.plan(SessionPlan::done("hello, world"));
    factory.lane_works();
    factory.down_once_landed();
    assert!(factory.closes_within(15), "it ends without a grace period");
    assert_eq!(factory.state_of(id), State::Waiting);
    let says = factory.says_it_ended();
    let names = format!("1 waiting: \"fix the greeting\" (unit {id}) waits on");
    assert!(says.contains(&names), "{says}");
}
