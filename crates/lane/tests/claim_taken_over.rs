#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use jiff::{SignedDuration, Timestamp};
use lane::{
    AskedHolder, ByKey, Clock, Cx, Drafts, Gh, Issue, Issues, LaneKind, Mode, Outcome, Programs,
    Repo, Settle, Settled, Stop, Took,
};
use machines::unit::State;
use serde_json::json;
use store::Store;
use support::Harness;
use support::fake_gh::FakeGh;
use tracker::{Claim, LabelFilter, NewQuestion, On, QuestionRef, Tracker, Unit};
use uuid::Uuid;

const REPO: &str = "o/r";
const KIND: &str = "issue";
const NUMBER: u64 = 12;
const TTL: SignedDuration = SignedDuration::from_mins(30);

struct Factory {
    root: PathBuf,
    state_dir: PathBuf,
    gh: Gh,
}

struct World {
    harness: Harness,
    fake: FakeGh,
}

impl World {
    fn new() -> World {
        let harness = Harness::new();
        let fake = FakeGh::new(&harness);
        World { harness, fake }
    }

    fn signed_in_as(&self, login: &str) {
        std::fs::write(
            self.fake.state.join("viewer"),
            json!({"login": login, "__typename": "User"}).to_string(),
        )
        .unwrap();
    }

    fn factory(&self, name: &str) -> Factory {
        let dir = self.harness.dir.path();
        let origin = self.harness.origin.to_str().unwrap();
        support::git(dir, &["clone", "-q", origin, name]);
        let state_dir = dir.join(format!("{name}-state"));
        std::fs::create_dir_all(&state_dir).unwrap();
        Factory {
            root: dir.join(name),
            state_dir,
            gh: Gh {
                factory: Some(name.to_owned()),
                ..self.fake.gh()
            },
        }
    }

    fn first(&self) -> Factory {
        Factory {
            root: self.harness.root.clone(),
            state_dir: self.harness.state_dir.clone(),
            gh: Gh {
                factory: Some(String::from("first")),
                ..self.fake.gh()
            },
        }
    }

    fn now(&self) -> Timestamp {
        self.harness.clock.now()
    }

    fn hours_pass(&self, hours: i64) {
        self.harness
            .clock
            .advance(SignedDuration::from_hours(hours));
        self.fake.now(self.now());
    }

    fn works(&self, factory: &Factory, programs: &Programs) -> Vec<Settled> {
        let mut store = factory.store();
        let mut setup = self.harness.setup(&mut store, &self.harness.worker);
        setup.repo = Repo::new(&factory.root);
        setup.state_dir = factory.state_dir.clone();
        setup.settings.gh = factory.gh.clone();
        setup.kind = Some(issue_kind(&factory.gh));
        lane::work(&mut setup, programs, Mode::Once).unwrap()
    }

    fn asks(&self, factory: &Factory) -> Result<AskedHolder, String> {
        lane::ask_holder(
            &factory.store(),
            &Drafts {
                gh: factory.gh.clone(),
                repo: Repo::new(&factory.root),
                git_limit: lane::DEFAULT_GIT_LIMIT,
            },
            &key(),
            self.now(),
        )
        .map_err(|error| error.to_string())
    }

    fn takes(&self, factory: &Factory) -> Result<Claim, String> {
        let took = lane::take_by_key(
            &mut factory.store(),
            &[issue_kind(&factory.gh)],
            &ByKey {
                key: &key(),
                holder: "owner-session",
                ttl: TTL,
                now: self.now(),
                max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
                repo: &Repo::new(&factory.root),
                git_limit: lane::DEFAULT_GIT_LIMIT,
                gh: &factory.gh,
                held_by_level: &tracker::HeldByLevel::default(),
            },
        );
        match took {
            Ok(Took::Claimed(claim)) => Ok(*claim),
            Ok(Took::Nothing(wait)) => Err(format!("{wait:?}")),
            Err(error) => Err(error.to_string()),
        }
    }

    fn taken_over_by(&self, factory: &Factory) {
        self.hours_pass(72);
        assert!(self.asks(factory).unwrap().now_asked);
        self.hours_pass(24);
        self.takes(factory).unwrap();
    }

    fn asks_which_way(&self, factory: &Factory) {
        Tracker::new(&mut factory.store())
            .add_question(
                &NewQuestion {
                    title: "Which way?",
                    name: Some("way"),
                    ..NewQuestion::default()
                },
                self.now(),
            )
            .unwrap();
    }

    fn held_by_a_waiting_unit(&self) -> Factory {
        let first = self.first();
        self.fake.now(self.now());
        self.asks_which_way(&first);
        self.works(&first, &Programs::new().with(KIND, waits_for_the_answer));
        assert_eq!(first.unit().state, State::Waiting);
        first
    }

    fn body(&self) -> String {
        self.fake.pr_file(1, "body")
    }

    fn tip(&self) -> String {
        support::git(
            &self.harness.origin,
            &["rev-parse", &format!("refs/heads/{}", branch())],
        )
    }

    fn comments(&self, login: &str, body: &str) {
        let comment = json!([{"author": {"login": login}, "body": body, "createdAt": self.now().to_string()}]);
        std::fs::write(self.fake.pr(1).join("comments"), comment.to_string()).unwrap();
    }

    fn asked_on_the_draft(&self) -> String {
        std::fs::read_to_string(self.fake.pr(1).join("said")).unwrap_or_default()
    }

    fn pushes_an_old_commit(&self) {
        let root = &self.harness.root;
        support::git(root, &["fetch", "-q", "origin"]);
        let tip = self.tip();
        let ran = std::process::Command::new("git")
            .args(["-c", "user.name=a", "-c", "user.email=a@localhost"])
            .args(["commit-tree", &format!("{tip}^{{tree}}"), "-p", &tip])
            .args(["-m", "written long ago"])
            .env("GIT_AUTHOR_DATE", "@1000000000 +0000")
            .env("GIT_COMMITTER_DATE", "@1000000000 +0000")
            .current_dir(root)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{ran:?}");
        let commit = String::from_utf8(ran.stdout).unwrap();
        let to = format!("{}:refs/heads/{}", commit.trim(), branch());
        support::git(root, &["push", "-q", "origin", &to]);
    }
}

impl Factory {
    fn store(&self) -> Store {
        Store::open(
            &self.state_dir.join("state.db"),
            Uuid::from_u128(support::STORE_ID),
        )
        .unwrap()
    }

    fn unit(&self) -> Unit {
        Tracker::new(&mut self.store()).list(None).unwrap()[0].clone()
    }

    fn requests(&self) -> Vec<String> {
        let store = self.store();
        let mut read = store
            .sql()
            .unwrap()
            .prepare("SELECT state FROM claim_request ORDER BY id")
            .unwrap();
        read.query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

fn key() -> String {
    lane::issue_key(REPO, NUMBER)
}

fn branch() -> String {
    tracker::branch_from_key(&key())
}

fn issue_kind(gh: &Gh) -> LaneKind {
    let gh = gh.clone();
    LaneKind::new("issues", move |take| {
        let queued = take.queued(&LabelFilter::default())?;
        if let Took::Claimed(_) = queued {
            return Ok(queued);
        }
        let issues = Issues::new(&gh, take.checkout(), REPO);
        let issue = Issue {
            number: NUMBER,
            title: String::from("fix the greeting"),
            body: String::new(),
            state: String::from("OPEN"),
            url: format!("https://github.test/{REPO}/issues/{NUMBER}"),
            labels: Vec::new(),
            assignees: Vec::new(),
        };
        issues.take_first(take, [issues.outside(&issue, KIND)])
    })
}

fn waits_for_the_answer(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    cx.wait_for_all([On::Question(QuestionRef::Name(String::from("way")))])?;
    tracing::info!(name: "test.went_on", "test.went_on");
    Ok(Outcome::HandedBack {
        why: String::from("later"),
    })
}

fn works_never(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    panic!("a lane took a unit it should not have")
}

#[test]
fn a_silent_claim_is_refused_on_day_two_asked_for_on_day_three_and_taken_on_day_four() {
    let world = World::new();
    let first = world.held_by_a_waiting_unit();
    world.pushes_an_old_commit();
    let pushed_before = world.tip();
    let second = world.factory("second");
    world.signed_in_as("newcomer");

    world.hours_pass(48);
    let refused = world.asks(&second).unwrap_err();
    assert!(refused.contains("is not silent"), "{refused}");
    assert!(refused.contains("keeper holds it"), "{refused}");
    assert_eq!(world.asked_on_the_draft(), "");
    assert!(second.requests().is_empty());

    world.hours_pass(24);
    let asked = world.asks(&second).unwrap();
    assert!(asked.now_asked && !asked.can_be_taken, "{asked:?}");
    let said = world.asked_on_the_draft();
    assert!(said.contains("@keeper, this draft holds o/r#12"), "{said}");
    world.hours_pass(1);
    assert!(!world.asks(&second).unwrap().now_asked);
    assert_eq!(world.fake.called("pr comment"), 1, "asked once");
    let early = world.takes(&second).unwrap_err();
    assert!(early.contains("has until"), "{early}");

    world.hours_pass(23);
    world.works(&second, &Programs::new().with(KIND, works_never));
    assert!(world.asks(&second).unwrap().can_be_taken);
    let claim = world.takes(&second).unwrap();
    assert_eq!(claim.unit.state, State::Claimed);
    assert_eq!(second.requests(), ["taken"]);
    let tip = world.tip();
    support::git(&second.root, &["fetch", "-q", "origin"]);
    assert_eq!(
        support::git(&second.root, &["rev-parse", &format!("{tip}^")]),
        pushed_before,
        "the new claim sits on what was already pushed"
    );
    assert_eq!(world.fake.on_branch(&branch()), [1], "the draft is kept");
    let body = world.body();
    for told in ["Held by: newcomer", "Factory: second", "being worked"] {
        assert!(body.contains(told), "{told}: {body}");
    }

    world.signed_in_as("keeper");
    world.hours_pass(24);
    Tracker::new(&mut first.store())
        .answer(
            &QuestionRef::Name(String::from("way")),
            None,
            "left",
            world.now(),
        )
        .unwrap();
    let (_, log) = support::captured(|| {
        world.works(&first, &Programs::new().with(KIND, waits_for_the_answer))
    });
    assert!(log.named("test.went_on").is_empty());
    assert_eq!(world.tip(), tip, "the first factory pushed nothing");
    assert!(world.body().contains("Held by: newcomer"));
    assert_eq!(world.fake.pr_file(1, "state"), "OPEN");
    let unit = first.unit();
    assert_eq!(unit.state, State::Dropped);
    let moves = Tracker::new(&mut first.store()).show(unit.id).unwrap().1;
    let note = &moves.last().unwrap().note;
    assert!(note.contains("newcomer took it over"), "{note}");
}

#[test]
fn a_unit_whose_question_is_never_answered_is_dropped_once_its_claim_was_taken_over() {
    let world = World::new();
    let first = world.held_by_a_waiting_unit();
    let second = world.factory("second");
    world.signed_in_as("newcomer");
    world.taken_over_by(&second);
    let (tip, body) = (world.tip(), world.body());

    world.signed_in_as("keeper");
    world.hours_pass(24);
    world.works(&first, &Programs::new().with(KIND, works_never));

    let unit = first.unit();
    assert_eq!(unit.state, State::Dropped);
    let moves = Tracker::new(&mut first.store()).show(unit.id).unwrap().1;
    let note = &moves.last().unwrap().note;
    assert!(note.contains("newcomer took it over"), "{note}");
    assert_eq!((world.tip(), world.body()), (tip, body));
    assert_eq!(world.fake.pr_file(1, "state"), "OPEN");
}

#[test]
fn a_waiting_unit_whose_branch_is_gone_is_kept_since_nobody_took_the_issue_over() {
    let world = World::new();
    let first = world.held_by_a_waiting_unit();
    support::git(
        &world.harness.origin,
        &["update-ref", "-d", &format!("refs/heads/{}", branch())],
    );
    world.hours_pass(24);
    let (_, log) = support::captured(|| {
        world.works(&first, &Programs::new().with(KIND, works_never));
    });
    assert_eq!(log.named("fence.lost_while_waiting").len(), 1);
    assert_eq!(first.unit().state, State::Waiting);
}

struct Overtaken {
    world: Rc<World>,
    body: Option<String>,
}

thread_local! {
    static OVERTAKEN: RefCell<Option<Overtaken>> = const { RefCell::new(None) };
}

fn is_overtaken_and_then_waits(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    OVERTAKEN.with_borrow_mut(|overtaken| {
        let Overtaken { world, body } = overtaken.as_mut().unwrap();
        body.get_or_insert_with(|| {
            let second = world.factory("second");
            world.signed_in_as("newcomer");
            world.taken_over_by(&second);
            world.signed_in_as("keeper");
            world.body()
        });
    });
    waits_for_the_answer(cx, unit)
}

#[test]
fn an_attempt_that_outlives_its_claim_leaves_the_new_holders_draft_as_it_is() {
    let world = Rc::new(World::new());
    let first = world.first();
    world.fake.now(world.now());
    world.asks_which_way(&first);
    OVERTAKEN.set(Some(Overtaken {
        world: Rc::clone(&world),
        body: None,
    }));
    let (settled, log) = support::captured(|| {
        world.works(
            &first,
            &Programs::new().with(KIND, is_overtaken_and_then_waits),
        )
    });
    let taken_over = OVERTAKEN.take().unwrap().body.unwrap();
    assert!(
        matches!(settled[0].settle, Settle::Suspended { .. }),
        "{settled:?}"
    );
    assert_eq!(log.named("fence.standing_not_told").len(), 1);
    assert_eq!(world.body(), taken_over);
    for told in ["Held by: newcomer", "being worked"] {
        assert!(taken_over.contains(told), "{told}: {taken_over}");
    }
}

fn asked_on_day_three(world: &World) -> Factory {
    world.held_by_a_waiting_unit();
    let second = world.factory("second");
    world.hours_pass(72);
    assert!(world.asks(&second).unwrap().now_asked);
    second
}

#[test]
fn taking_over_a_silent_claim_clears_remark_refs_only_on_its_branch() {
    let world = World::new();
    let second = asked_on_day_three(&world);
    let origin = &world.harness.origin;
    let refs = format!("{}{}", lane::REMARKS_HEARD_REFS, branch());
    let other = format!("{refs}0/listens");
    let tag = format!("refs/tags/archive/{refs}/listens");
    for name in [
        &format!("{refs}/listens"),
        &format!("{refs}/0a1b2c3d4e5f"),
        &other,
        &tag,
    ] {
        support::git(origin, &["update-ref", name, "main"]);
    }
    world.hours_pass(24);
    world.takes(&second).unwrap();
    assert_eq!(world.fake.on_branch(&branch()), [1]);
    assert_eq!(
        support::git(origin, &["rev-parse", "--verify", &tag]),
        support::git(origin, &["rev-parse", "main"])
    );
    assert_eq!(
        support::git(
            origin,
            &[
                "for-each-ref",
                "--format=%(refname)",
                lane::REMARKS_HEARD_REFS
            ]
        ),
        other,
        "clear the previous holder's listener and heard marks when pushing the new claim"
    );
}

#[test]
fn refusing_to_clear_the_listener_keeps_the_silent_holder_in_place() {
    let world = World::new();
    let second = asked_on_day_three(&world);
    let before = world.tip();
    let origin = &world.harness.origin;
    let listener = format!("{}{}/listens", lane::REMARKS_HEARD_REFS, branch());
    support::git(origin, &["update-ref", &listener, "main"]);
    os::write_program(
        origin.join("hooks/update"),
        format!("#!/bin/sh\ntest \"$1\" != '{listener}'\n"),
    )
    .unwrap();
    world.hours_pass(24);
    world.takes(&second).unwrap_err();
    assert_eq!(
        world.tip(),
        before,
        "push the new claim and remove the listener atomically"
    );
}

#[test]
fn a_comment_by_the_holder_during_the_wait_ends_the_request() {
    let world = World::new();
    let second = asked_on_day_three(&world);
    world.hours_pass(5);
    world.comments("Keeper", "still on it");
    world.hours_pass(19);
    let refused = world.takes(&second).unwrap_err();
    assert!(refused.contains("stays with keeper"), "{refused}");
    assert!(refused.contains("commented"), "{refused}");
    assert_eq!(second.requests(), ["answered"]);
    let again = world.asks(&second).unwrap_err();
    assert!(again.contains("is not silent"), "{again}");
}

#[test]
fn a_push_during_the_wait_ends_the_request_however_old_its_commit_is() {
    let world = World::new();
    let second = asked_on_day_three(&world);
    world.pushes_an_old_commit();
    world.hours_pass(24);
    let over = world.asks(&second).unwrap();
    assert!(over.answered && !over.can_be_taken, "{over:?}");
    assert!(over.to_string().contains("pushed"), "{over}");
    assert_eq!(second.requests(), ["answered"]);
    world.takes(&second).unwrap_err();
}

#[test]
fn a_push_github_tells_of_counts_though_its_commit_is_old() {
    let world = World::new();
    world.held_by_a_waiting_unit();
    let second = world.factory("second");
    world.hours_pass(72);
    let pushed = json!([{"timestamp": world.now().to_string(), "activity_type": "push"}]);
    std::fs::write(
        world
            .fake
            .state
            .join(format!("pushed-to-{}", branch().replace('/', "-"))),
        pushed.to_string(),
    )
    .unwrap();
    world.hours_pass(48);
    let refused = world.asks(&second).unwrap_err();
    assert!(
        refused.contains("its branch was pushed to 2 days ago"),
        "{refused}"
    );
}

#[test]
fn neither_the_askers_own_comment_nor_somebody_elses_is_a_sign_of_the_holder() {
    let world = World::new();
    let second = asked_on_day_three(&world);
    world.comments("keeper", &world.asked_on_the_draft());
    world.hours_pass(24);
    assert!(world.asks(&second).unwrap().can_be_taken);
    world.comments("passer-by", "any news?");
    assert!(world.asks(&second).unwrap().can_be_taken);
    world.takes(&second).unwrap();
}

#[test]
fn a_factory_that_runs_confirms_once_a_day_while_its_unit_waits_and_cannot_be_asked() {
    let world = World::new();
    let first = world.held_by_a_waiting_unit();
    let programs = Programs::new().with(KIND, waits_for_the_answer);
    let edits = world.fake.called("pr edit");
    for day in 1..=4 {
        world.hours_pass(24);
        world.works(&first, &programs);
        world.works(&first, &programs);
        assert_eq!(world.fake.called("pr edit"), edits + day);
    }
    assert!(world.body().contains("waits for an answer"));
    let refused = world.asks(&world.factory("second")).unwrap_err();
    assert!(
        refused.contains("confirmed the claim less than a minute ago"),
        "{refused}"
    );
}

#[test]
fn a_confirmation_during_the_wait_ends_the_request() {
    let world = World::new();
    let first = world.held_by_a_waiting_unit();
    let second = world.factory("second");
    world.hours_pass(72);
    world.asks(&second).unwrap();
    world.works(&first, &Programs::new().with(KIND, waits_for_the_answer));
    world.hours_pass(24);
    let refused = world.takes(&second).unwrap_err();
    assert!(refused.contains("confirmed the claim"), "{refused}");
    assert_eq!(second.requests(), ["answered"]);
}

#[test]
fn of_two_factories_that_asked_for_one_claim_exactly_one_gets_it() {
    let world = World::new();
    let second = asked_on_day_three(&world);
    let third = world.factory("third");
    world.asks(&third).unwrap();
    world.hours_pass(24);
    let barrier = std::sync::Barrier::new(2);
    let took: Vec<Result<Claim, String>> = std::thread::scope(|scope| {
        let (world, barrier) = (&world, &barrier);
        let handles = [&second, &third].map(|factory| {
            scope.spawn(move || {
                barrier.wait();
                world.takes(factory)
            })
        });
        handles.map(|handle| handle.join().unwrap()).into()
    });
    assert_eq!(
        took.iter().filter(|took| took.is_ok()).count(),
        1,
        "{took:?}"
    );
    let (winner, loser) = match &took[0] {
        Ok(_) => (&second, &third),
        Err(_) => (&third, &second),
    };
    let fence = tracker::fence_of(winner.store().sql().unwrap(), winner.unit().id)
        .unwrap()
        .unwrap();
    assert_eq!(world.tip(), fence.claim);
    world.takes(loser).unwrap_err();
    assert_eq!(world.tip(), fence.claim);
}

#[test]
fn a_claim_from_before_confirmations_is_measured_from_its_last_push_or_comment() {
    let world = World::new();
    world.held_by_a_waiting_unit();
    let earlier = format!(
        "Closes {REPO}#{NUMBER}\n\nwf took this issue: while this draft is open, no other machine's lane or session takes it. Closing it lets the issue go."
    );
    std::fs::write(world.fake.pr(1).join("body"), &earlier).unwrap();
    let second = world.factory("second");
    world.hours_pass(60);
    world.comments("keeper", "nearly there");
    world.hours_pass(60);
    let refused = world.asks(&second).unwrap_err();
    assert!(
        refused.contains("commented on the draft 2 days ago"),
        "{refused}"
    );
    world.hours_pass(12);
    assert!(world.asks(&second).unwrap().now_asked);
    world.hours_pass(24);
    world.takes(&second).unwrap();
    assert!(world.body().contains("Factory: second"), "{}", world.body());
}

#[test]
fn a_request_whose_comment_was_posted_before_a_crash_is_not_posted_again() {
    let world = World::new();
    world.held_by_a_waiting_unit();
    let second = world.factory("second");
    world.hours_pass(72);
    std::fs::write(world.fake.state.join("refuse_comment"), "HTTP 500: no\n").unwrap();
    world.asks(&second).unwrap_err();
    assert_eq!(second.requests(), ["asking"]);
    let not_yet = world.takes(&second).unwrap_err();
    assert!(not_yet.contains("not posted yet"), "{not_yet}");
    let token: String = second
        .store()
        .sql()
        .unwrap()
        .query_row("SELECT token FROM claim_request", [], |row| row.get(0))
        .unwrap();
    world.comments(
        "keeper",
        &format!("<!-- wf claim: asked {token} -->\n@keeper, ..."),
    );
    std::fs::remove_file(world.fake.state.join("refuse_comment")).unwrap();
    world.hours_pass(2);
    assert!(world.asks(&second).unwrap().now_asked);
    assert_eq!(world.asked_on_the_draft(), "");
    world.hours_pass(22);
    world.takes(&second).unwrap();
}

#[test]
fn a_draft_ready_for_review_and_ones_own_claim_are_not_asked_for() {
    let world = World::new();
    let first = world.held_by_a_waiting_unit();
    let second = world.factory("second");
    world.hours_pass(96);
    let own = world.asks(&first).unwrap_err();
    assert!(own.contains("of this factory holds"), "{own}");
    std::fs::remove_file(world.fake.pr(1).join("draft")).unwrap();
    let ready = world.asks(&second).unwrap_err();
    assert!(ready.contains("ready for review"), "{ready}");
    assert_eq!(world.fake.called("pr comment"), 0);
}
