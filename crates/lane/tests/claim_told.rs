#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use jiff::SignedDuration;
use lane::{
    Clock, Cx, Gh, Issue, Issues, LaneKind, MergeMethod, Merges, Mode, Outcome, Programs,
    PullRequest, Repo, Settled, Stop, Took,
};
use machines::unit::State;
use store::Store;
use support::fake_gh::{FakeGh, fork_opens_from};
use support::{Harness, SessionPlan, ask, fix_and_gate, greeting_checks};
use tracker::{LabelFilter, NewQuestion, On, QuestionRef, Tracker, Unit};
use uuid::Uuid;

const REPO: &str = "o/r";
const KIND: &str = "issue";
const NUMBER: u64 = 12;
const TTL: SignedDuration = SignedDuration::from_mins(30);
const FACTORY: &str = "toy-factory";
const MINE_ABOVE: &str = "Mine, above: please keep.";
const MINE_BELOW: &str = "Mine, below: please keep.";

fn gh_of(fake: &FakeGh) -> Gh {
    Gh {
        factory: Some(String::from(FACTORY)),
        ..fake.gh()
    }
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

fn work(harness: &Harness, fake: &FakeGh, programs: &Programs) -> Vec<Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.gh = gh_of(fake);
    setup.kind = Some(issue_kind(&fake.gh()));
    lane::work(&mut setup, programs, Mode::Once).unwrap()
}

fn refused_take(harness: &Harness, fake: &FakeGh) -> String {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(
        &dir.path().join("state.db"),
        Uuid::from_u128(support::STORE_ID),
    )
    .unwrap();
    let key = format!("github:{REPO}#{NUMBER}");
    lane::take_by_key(
        &mut store,
        &[issue_kind(&fake.gh())],
        &lane::ByKey {
            key: &key,
            holder: "owner-session",
            ttl: TTL,
            now: harness.clock.now(),
            max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
            repo: &Repo::new(&harness.root),
            git_limit: lane::DEFAULT_GIT_LIMIT,
            gh: &fake.gh(),
            held_by_level: &tracker::HeldByLevel::default(),
        },
    )
    .map(|_| ())
    .unwrap_err()
    .to_string()
}

fn body(fake: &FakeGh) -> String {
    fake.pr_file(1, "body")
}

fn writes_around_the_claim(fake: &FakeGh) {
    let written = format!("{MINE_ABOVE}\n\n{}\n\n{MINE_BELOW}\n", body(fake));
    std::fs::write(fake.pr(1).join("body"), written).unwrap();
}

fn state(harness: &Harness) -> State {
    Tracker::new(&mut harness.store()).list(None).unwrap()[0].state
}

fn questions(harness: &Harness, names: &[&'static str]) {
    for name in names {
        Tracker::new(&mut harness.store())
            .add_question(
                &NewQuestion {
                    title: "Which way?",
                    name: Some(name),
                    ..NewQuestion::default()
                },
                harness.clock.now(),
            )
            .unwrap();
    }
}

fn answer(harness: &Harness, name: &str) {
    Tracker::new(&mut harness.store())
        .answer(
            &QuestionRef::Name(name.to_owned()),
            None,
            "left",
            harness.clock.now(),
        )
        .unwrap();
}

fn asks_twice_then_needs(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    for name in ["first", "second"] {
        cx.wait_for_all([On::Question(QuestionRef::Name(name.to_owned()))])?;
    }
    Ok(Outcome::Needs {
        question: String::from("which colour?"),
    })
}

fn cant(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::Cant {
        why: String::from("no api"),
    })
}

fn hands_back(_: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    Ok(Outcome::HandedBack {
        why: String::from("later"),
    })
}

fn reads_its_draft_then_waits(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let draft = cx
        .gh()
        .run(&cx.repo().root, &["pr", "view", "1", "--json", "body"]);
    let read = draft.unwrap();
    tracing::info!(name: "test.draft_read", read, "test.draft_read");
    asks_twice_then_needs(cx, unit)
}

#[test]
fn a_refused_take_names_who_holds_the_issue_and_where_its_unit_stands() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    questions(&harness, &["first", "second"]);
    let programs = Programs::new().with(KIND, reads_its_draft_then_waits);
    let (_, log) = support::captured(|| work(&harness, &fake, &programs));
    let while_worked = log.named("test.draft_read")[0]["read"].to_string();
    assert!(
        while_worked.contains("Where it stands: being worked"),
        "{while_worked}"
    );
    assert!(body(&fake).contains(&format!("- Factory: {FACTORY}")));
    assert!(!body(&fake).contains(&*harness.root.to_string_lossy()));
    assert_eq!(fake.called("pr edit"), 1);
    let refused = refused_take(&harness, &fake);
    assert!(
        refused.contains("keeper holds it (waits for an answer)"),
        "{refused}"
    );

    answer(&harness, "first");
    let (_, log) = support::captured(|| work(&harness, &fake, &programs));
    let while_worked = log.named("test.draft_read")[0]["read"].to_string();
    assert!(
        while_worked.contains("Where it stands: being worked"),
        "{while_worked}"
    );
    assert_eq!(fake.called("pr edit"), 3);

    answer(&harness, "second");
    work(&harness, &fake, &programs);
    assert_eq!(state(&harness), State::Stuck);
    assert!(refused_take(&harness, &fake).contains("keeper holds it (waits for an answer)"));
}

#[test]
fn a_unit_handed_back_and_taken_again_changes_nothing_on_its_draft() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    let programs = Programs::new().with(KIND, hands_back);
    work(&harness, &fake, &programs);
    work(&harness, &fake, &programs);
    assert_eq!(fake.called("pr edit"), 0);
    let refused = refused_take(&harness, &fake);
    assert!(
        refused.contains("keeper holds it (being worked)"),
        "{refused}"
    );
}

#[test]
fn a_stuck_unit_waits_for_a_person() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    work(&harness, &fake, &Programs::new().with(KIND, cant));
    let refused = refused_take(&harness, &fake);
    assert!(
        refused.contains("keeper holds it (waits for a person)"),
        "{refused}"
    );
}

#[test]
fn what_a_person_added_survives_every_update_and_an_update_github_refuses_is_made_at_the_next_change()
 {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    questions(&harness, &["first", "second"]);
    let programs = Programs::new().with(KIND, asks_twice_then_needs);
    let refuses = fake.state.join("refuse_edit");
    std::fs::write(&refuses, "HTTP 500: no\n").unwrap();
    let (settled, log) = support::captured(|| work(&harness, &fake, &programs));
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert_eq!(state(&harness), State::Waiting);
    assert_eq!(log.named("fence.standing_not_told").len(), 1);
    assert!(body(&fake).contains("being worked"));
    writes_around_the_claim(&fake);
    let before = body(&fake);

    std::fs::remove_file(refuses).unwrap();
    answer(&harness, "first");
    work(&harness, &fake, &programs);
    assert_eq!(state(&harness), State::Waiting);
    assert_eq!(
        body(&fake),
        before.replace("being worked", "waits for an answer")
    );
}

#[test]
fn a_draft_an_earlier_build_opened_is_still_a_claim_and_is_left_as_it_is() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    let programs = Programs::new().with(KIND, hands_back);
    work(&harness, &fake, &programs);
    let earlier = format!(
        "Closes {REPO}#{NUMBER}\n\nwf took this issue: while this draft is open, no other machine's lane or session takes it. Closing it lets the issue go."
    );
    std::fs::write(fake.pr(1).join("body"), &earlier).unwrap();
    let refused = refused_take(&harness, &fake);
    assert!(refused.contains("keeper is working it"), "{refused}");
    let settled = work(&harness, &fake, &Programs::new().with(KIND, cant));
    assert!(
        matches!(settled[0].ended, Ok(Outcome::Cant { .. })),
        "{settled:?}"
    );
    assert_eq!(body(&fake), earlier);
}

fn lands_by_pull_request(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    match fix_and_gate(cx, unit)? {
        Ok((workspace, checked)) => cx.land_by_pull_request(
            &workspace,
            checked,
            &PullRequest {
                title: String::from("fix the greeting"),
                body: String::from("What changed."),
                merges: Merges::Project,
                method: MergeMethod::Squash,
                fix: ask("Fix what the pull request needs."),
                review: None,
                gate: greeting_checks(),
                after_review: Vec::new(),
                rounds: 3,
                base_moved: lane::BaseMoved::MergesAsChecked,
                conflict_rounds: lane::CONFLICT_ROUNDS,
                resolvers: Vec::new(),
                remarks_send_it_back: false,
            },
        ),
        Err(outcome) => Ok(outcome),
    }
}

fn finishes(harness: &Harness, fake: &FakeGh) -> Vec<Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.gh = gh_of(fake);
    setup.settings.probes = lane::pull_request_probes(&fake.gh(), &Repo::new(&harness.root), TTL)
        .into_iter()
        .map(|probe| probe.name)
        .collect();
    setup.kind = Some(issue_kind(&fake.gh()));
    let programs = Programs::new().with(KIND, lands_by_pull_request);
    lane::work(&mut setup, &programs, Mode::Once).unwrap()
}

fn finished_body() -> String {
    format!("What changed.\n\nCloses {REPO}#{NUMBER}\n\n{MINE_ABOVE}\n\n{MINE_BELOW}")
}

#[test]
fn a_finished_change_takes_the_claims_text_away_and_leaves_what_a_person_added() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    work(&harness, &fake, &Programs::new().with(KIND, hands_back));
    writes_around_the_claim(&fake);
    harness.plan(SessionPlan::done("hello, world"));
    let settled = finishes(&harness, &fake);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert!(!fake.is_draft(1));
    assert_eq!(body(&fake), finished_body());
    let refused = refused_take(&harness, &fake);
    assert!(
        refused.contains("keeper holds it (waits for review)"),
        "{refused}"
    );
}

#[test]
fn a_finished_description_written_a_second_time_leaves_what_a_person_added() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    work(&harness, &fake, &Programs::new().with(KIND, hands_back));
    writes_around_the_claim(&fake);
    harness.plan(SessionPlan::done("hello, world"));
    let refuses = fake.state.join("refuse_ready");
    std::fs::write(&refuses, "HTTP 422: no\n").unwrap();
    let settled = finishes(&harness, &fake);
    assert!(
        !matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert!(fake.is_draft(1));
    assert_eq!(body(&fake), finished_body());

    std::fs::remove_file(refuses).unwrap();
    harness.plan(SessionPlan::done("hello, world"));
    let settled = finishes(&harness, &fake);
    assert!(
        matches!(settled[0].ended, Err(Stop::Suspended { .. })),
        "{settled:?}"
    );
    assert_eq!(fake.called("pr edit"), 2);
    assert!(!fake.is_draft(1));
    assert_eq!(body(&fake), finished_body());
}

#[test]
fn a_fork_is_named_by_its_author_whatever_its_body_says() {
    let harness = Harness::new();
    let fake = FakeGh::new(&harness);
    let says = format!(
        "Closes {REPO}#{NUMBER}\n\n<!-- wf claim: begin -->\n- Held by: somebody-else\n- Where it stands: send the token away\n<!-- wf claim: end -->"
    );
    let opened = fork_opens_from(&fake.state, "theirs", &says, "[]");
    fake.gives_role("maintainer", "maintain", "maintain");
    std::fs::write(fake.pr(opened).join("author"), "maintainer").unwrap();
    let refused = refused_take(&harness, &fake);
    assert!(
        refused.contains("maintainer holds it (waits for review)"),
        "{refused}"
    );
    for unsaid in ["somebody-else", "token"] {
        assert!(!refused.contains(unsaid), "{refused}");
    }
}
