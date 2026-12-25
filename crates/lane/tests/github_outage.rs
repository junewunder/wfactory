#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use jiff::SignedDuration;
use lane::{
    Clock, Cx, Gh, Issue, Issues, LaneKind, Mode, Outcome, Programs, Stop, Took, VirtualClock,
};
use machines::unit::State;
use support::Harness;
use support::fake_gh::FakeGh;
use tracker::{Cause, LabelFilter, Tracker, Unit, Wait};

const REPO: &str = "o/r";
const KIND: &str = "issue";
const BAD_GATEWAY: &str = "HTTP 502: Bad Gateway (https://api.github.com/graphql)";

fn issue(number: u64) -> Issue {
    Issue {
        number,
        title: format!("issue {number}"),
        body: String::new(),
        state: String::from("OPEN"),
        url: format!("https://github.test/{REPO}/issues/{number}"),
        labels: Vec::new(),
        assignees: Vec::new(),
    }
}

fn github(harness: &Harness, issues: u64) -> FakeGh {
    let fake = FakeGh::new(harness);
    let listed: Vec<Issue> = (1..=issues).map(issue).collect();
    std::fs::write(
        fake.state.join("issues"),
        serde_json::to_string(&listed).unwrap(),
    )
    .unwrap();
    fake
}

fn gh_of(fake: &FakeGh) -> Gh {
    let mut gh = fake.shared();
    gh.backoff.first_wait = lane::FIRST_WAIT;
    gh.backoff.longest_wait = lane::LONGEST_WAIT;
    gh
}

fn gh_that_creates_no_pull_request(harness: &Harness, fake: &FakeGh) -> Gh {
    let program = harness.dir.path().join("failing-gh");
    os::write_program(
        &program,
        format!(
            "#!/bin/sh\nif [ \"$1 $2\" = 'pr create' ] && [ ! -e '{}' ]; then echo '{BAD_GATEWAY}' >&2; exit 1; fi\nexec '{}' \"$@\"\n",
            fake.state.join("back").display(),
            fake.program.display()
        ),
    )
    .unwrap();
    Gh {
        program,
        ..gh_of(fake)
    }
}

fn listed_issues(gh: &Gh) -> LaneKind {
    let gh = gh.clone();
    LaneKind::new("issues", move |take| {
        let queued = take.queued(&LabelFilter::default())?;
        if let Took::Claimed(_) = queued {
            return Ok(queued);
        }
        let issues = Issues::new(&gh, take.checkout(), REPO);
        let listed = issues.list("")?;
        let took =
            issues.take_first(take, listed.iter().map(|issue| issues.outside(issue, KIND)))?;
        Ok(match took {
            Took::Nothing(Wait::Empty) => queued,
            took => took,
        })
    })
}

fn works(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    cx.workspace()?;
    Ok(Outcome::finished("worked"))
}

fn lane_works_once(harness: &Harness, gh: &Gh, holder: &str) -> Vec<lane::Settled> {
    lane_works_once_within(harness, gh, holder, lane::DEFAULT_GIT_LIMIT)
}

fn lane_works_once_within(
    harness: &Harness,
    gh: &Gh,
    holder: &str,
    git_limit: Duration,
) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.holder = holder.to_owned();
    setup.settings.gh = gh.clone();
    setup.settings.git_limit = git_limit;
    setup.kind = Some(listed_issues(gh));
    lane::work(&mut setup, &Programs::new().with(KIND, works), Mode::Once).unwrap()
}

fn units(harness: &Harness) -> Vec<Unit> {
    Tracker::new(&mut harness.store()).list(None).unwrap()
}

fn counted(harness: &Harness, unit: &Unit) -> u32 {
    tracker::counted_attempts(harness.store().sql().unwrap(), unit.id, unit.attempt).unwrap()
}

#[test]
fn eight_listed_issues_are_all_takeable_after_ten_minutes_in_which_no_pull_request_can_be_made() {
    let harness = Harness::new();
    let fake = github(&harness, 8);
    let gh = gh_that_creates_no_pull_request(&harness, &fake);
    let began = harness.clock.now();
    let since = || harness.clock.now().duration_since(began);
    let (_, log) = support::captured(|| {
        for holder in ["lane-1", "lane-2"].iter().cycle() {
            if since() >= SignedDuration::from_mins(10) {
                break;
            }
            lane_works_once(&harness, &gh, holder);
        }
    });
    let waits = log.named("github.unanswered");
    let in_a_row: Vec<&str> = waits.iter().map(|wait| wait["in_a_row"].as_str()).collect();
    assert_eq!(
        in_a_row,
        ["1", "2", "3", "4", "5"],
        "the lanes share a wait of 1, 2, 4, 8 and then 8 minutes again: {waits:?}"
    );
    for unit in units(&harness) {
        assert_eq!(unit.state, State::Queued, "{unit:?}");
        assert_eq!(counted(&harness, &unit), 0, "{unit:?}");
    }
    std::fs::write(fake.state.join("back"), "").unwrap();
    for _ in 0..8 {
        lane_works_once(&harness, &gh, "lane-1");
    }
    let done = units(&harness);
    assert_eq!(done.len(), 8);
    assert!(
        done.iter().all(|unit| unit.state == State::Done),
        "{done:?}"
    );
    let known = lane::read_github(&lane::outage_file(gh.backoff.file.as_ref().unwrap()));
    assert_eq!(known.state, machines::github::State::Answering);
}

#[test]
fn an_attempt_that_cannot_make_its_pull_request_ends_as_network_and_does_not_count() {
    let harness = Harness::new();
    let fake = github(&harness, 1);
    let gh = gh_that_creates_no_pull_request(&harness, &fake);
    assert!(lane_works_once(&harness, &gh, "lane-1").is_empty());
    let settled = lane_works_once(&harness, &gh, "lane-1");
    assert!(
        matches!(&settled[0].ended, Err(Stop::Broken(error)) if error.to_string().contains(BAD_GATEWAY)),
        "{settled:?}"
    );
    let unit = &units(&harness)[0];
    let (_, transitions) = Tracker::new(&mut harness.store()).show(unit.id).unwrap();
    let last = transitions.last().unwrap();
    assert_eq!((last.to, &last.cause), (State::Queued, &Cause::Network));
    assert_eq!((unit.attempt, counted(&harness, unit)), (2, 0));
}

static SLOW_WORK: OnceLock<Arc<VirtualClock>> = OnceLock::new();
const SLOW: SignedDuration = SignedDuration::from_mins(15);

fn works_long_then_opens_a_pull_request(cx: &mut Cx<'_>, _unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    SLOW_WORK.get().unwrap().advance(SLOW);
    cx.gh()
        .run(&workspace.path, &["pr", "create"])
        .map_err(lane::Error::from)?;
    Ok(Outcome::finished("opened"))
}

#[test]
fn the_wait_doubles_even_when_each_attempt_outlasts_the_time_a_refusal_is_remembered() {
    assert!(SLOW > lane::REFUSALS_FORGOTTEN_AFTER);
    let harness = Harness::new();
    let fake = github(&harness, 0);
    let gh = gh_that_creates_no_pull_request(&harness, &fake);
    assert!(SLOW_WORK.set(harness.clock.clone()).is_ok());
    Tracker::new(&mut harness.store())
        .add("slow", "", "slow", harness.clock.now())
        .unwrap();
    let file = lane::outage_file(gh.backoff.file.as_ref().unwrap());
    let mut waits = Vec::new();
    let mut first_failed = None;
    for _ in 0..5 {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.gh = gh.clone();
        let programs = Programs::new().with("slow", works_long_then_opens_a_pull_request);
        let settled = lane::work(&mut setup, &programs, Mode::Once).unwrap();
        assert!(
            matches!(&settled[0].ended, Err(Stop::Broken(error)) if error.unanswered().is_some()),
            "{settled:?}"
        );
        let last = lane::read_github(&file).last.unwrap();
        first_failed.get_or_insert(last.at);
        assert_eq!(last.first_at, first_failed);
        waits.push(last.until.duration_since(last.at).as_mins());
    }
    assert_eq!(waits, [1, 2, 4, 8, 8]);
    let unit = &units(&harness)[0];
    assert_eq!((unit.state, counted(&harness, unit)), (State::Queued, 0));
}

fn a_server_that_never_answers() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    std::thread::spawn(move || listener.incoming().collect::<Vec<_>>());
    format!("http://{at}/o/r.git")
}

fn a_server_that_is_down() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for asked in listener.incoming() {
            let mut asked = asked.unwrap();
            let _ = asked.read(&mut [0; 4096]);
            let _ = asked.write_all(
                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    format!("http://{at}/o/r.git")
}

fn nothing_listens() -> String {
    let at = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    format!("http://{at}/o/r.git")
}

#[test]
fn a_push_of_the_claim_that_reaches_no_working_server_ends_as_network_and_does_not_count() {
    for (url, says, git_limit) in [
        (a_server_that_is_down(), "503", lane::DEFAULT_GIT_LIMIT),
        (nothing_listens(), "connect to", lane::DEFAULT_GIT_LIMIT),
        (
            a_server_that_never_answers(),
            "gave no answer within",
            Duration::from_secs(4),
        ),
    ] {
        let harness = Harness::new();
        let fake = github(&harness, 1);
        let gh = gh_of(&fake);
        support::git(
            &harness.root,
            &["remote", "set-url", "--push", "origin", &url],
        );
        lane_works_once_within(&harness, &gh, "lane-1", git_limit);
        let settled = lane_works_once_within(&harness, &gh, "lane-1", git_limit);
        let Err(Stop::Broken(error)) = &settled[0].ended else {
            panic!("{settled:?}");
        };
        assert!(error.to_string().contains(says), "{error}");
        let unit = &units(&harness)[0];
        let (_, transitions) = Tracker::new(&mut harness.store()).show(unit.id).unwrap();
        assert_eq!(transitions.last().unwrap().cause, Cause::Network);
        assert_eq!(unit.state, State::Queued);
        assert_eq!(counted(&harness, unit), 0);
    }
}

#[test]
fn a_push_of_the_claim_a_hook_refuses_counts_says_the_hooks_words_and_begins_no_wait() {
    let harness = Harness::new();
    let fake = github(&harness, 1);
    let gh = gh_of(&fake);
    os::write_program(
        harness.origin.join("hooks").join("pre-receive"),
        "#!/bin/sh\necho 'branches named wf are closed: HTTP 502' >&2\nexit 1\n",
    )
    .unwrap();
    lane_works_once(&harness, &gh, "lane-1");
    let settled = lane_works_once(&harness, &gh, "lane-1");
    let Err(Stop::Broken(error)) = &settled[0].ended else {
        panic!("{settled:?}");
    };
    assert!(
        error.to_string().contains("branches named wf are closed"),
        "{error}"
    );
    let unit = &units(&harness)[0];
    let (_, transitions) = Tracker::new(&mut harness.store()).show(unit.id).unwrap();
    assert_eq!(transitions.last().unwrap().cause, Cause::Harness);
    assert_eq!(counted(&harness, unit), 1);
    assert!(!lane::outage_file(gh.backoff.file.as_ref().unwrap()).exists());
}

fn gh_signed_out_of(harness: &Harness, fake: &FakeGh) -> Gh {
    let program = harness.dir.path().join("signed-out-gh");
    os::write_program(
        &program,
        "#!/bin/sh\necho 'To get started with GitHub CLI, please run:  gh auth login' >&2\nexit 4\n",
    )
    .unwrap();
    Gh {
        program,
        ..gh_of(fake)
    }
}

#[test]
fn a_look_without_a_sign_in_is_kept_from_the_first_one_until_one_look_succeeds() {
    let harness = Harness::new();
    let fake = github(&harness, 1);
    let state_dir = harness.store().state_dir().to_path_buf();
    let signed_out = gh_signed_out_of(&harness, &fake);
    let began = harness.clock.now();
    assert!(lane_works_once(&harness, &signed_out, "lane-1").is_empty());
    harness.clock.advance(SignedDuration::from_mins(5));
    assert!(lane_works_once(&harness, &signed_out, "lane-2").is_empty());
    let looks = lane::looks(&state_dir);
    let failed = looks.failed("issues").unwrap();
    assert_eq!((failed.since, failed.in_a_row), (began, 2));
    assert!(failed.at > began);
    assert!(failed.why.contains("gh auth login"), "{}", failed.why);
    assert_eq!(failed.signed_out_of.as_deref(), Some("github.com"));

    let settled = lane_works_once(&harness, &gh_of(&fake), "lane-1");
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(lane::looks(&state_dir), lane::Looks::default());
}

fn queued_from_github(harness: &Harness, number: u64) {
    Tracker::new(&mut harness.store())
        .ensure_outside(
            &lane::issue_key(REPO, number),
            &tracker::NewUnit {
                title: "queued by hand",
                kind: KIND,
                ..tracker::NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap();
}

fn queue_lane_looks_once(harness: &Harness, gh: &Gh) -> Vec<lane::Settled> {
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.gh = gh.clone();
    setup.kind = Some(LaneKind::queue());
    lane::work(&mut setup, &Programs::new().with(KIND, works), Mode::Once).unwrap()
}

#[test]
fn a_queue_lane_that_passes_over_its_issues_without_a_sign_in_keeps_a_failed_look() {
    let harness = Harness::new();
    let fake = github(&harness, 1);
    let state_dir = harness.store().state_dir().to_path_buf();
    let signed_out = gh_signed_out_of(&harness, &fake);
    queued_from_github(&harness, 1);
    let began = harness.clock.now();
    for _ in 0..2 {
        assert!(queue_lane_looks_once(&harness, &signed_out).is_empty());
        harness.clock.advance(SignedDuration::from_mins(5));
    }
    let kept = lane::looks(&state_dir);
    let failed = kept.failed(lane::QUEUE_KIND).unwrap();
    assert_eq!(failed.since, began);
    assert!(failed.at > began && failed.in_a_row > 1, "{failed:?}");
    assert!(failed.why.contains("gh auth login"), "{}", failed.why);
    assert_eq!(failed.signed_out_of.as_deref(), Some("github.com"));

    Tracker::new(&mut harness.store())
        .add("needs no GitHub", "", KIND, harness.clock.now())
        .unwrap();
    assert_eq!(queue_lane_looks_once(&harness, &signed_out).len(), 1);
    assert_eq!(lane::looks(&state_dir), kept, "no look at GitHub succeeded");

    assert_eq!(queue_lane_looks_once(&harness, &gh_of(&fake)).len(), 1);
    assert_eq!(lane::looks(&state_dir), lane::Looks::default());
}

#[test]
fn a_queued_issue_that_is_refused_for_itself_is_no_failed_look() {
    let harness = Harness::new();
    let fake = github(&harness, 1);
    let state_dir = harness.store().state_dir().to_path_buf();
    let no_such_issue = harness.dir.path().join("no-such-issue-gh");
    os::write_program(
        &no_such_issue,
        "#!/bin/sh\necho 'GraphQL: Could not resolve to an issue or pull request with the number of 1. (repository.issue)' >&2\nexit 1\n",
    )
    .unwrap();
    queued_from_github(&harness, 1);
    let gh = Gh {
        program: no_such_issue,
        ..gh_of(&fake)
    };
    let (settled, log) = support::captured(|| queue_lane_looks_once(&harness, &gh));
    assert!(settled.is_empty(), "{settled:?}");
    assert!(!log.named("take.queued_issue_passed_over").is_empty());
    assert_eq!(lane::looks(&state_dir), lane::Looks::default());
}

#[test]
fn a_lane_that_passed_over_a_queued_issue_and_has_no_other_candidate_does_not_say_it_found_nothing()
{
    let harness = Harness::new();
    let fake = github(&harness, 1);
    let rate_limited = harness.dir.path().join("rate-limited-gh");
    os::write_program(
        &rate_limited,
        "#!/bin/sh\necho 'HTTP 403: API rate limit exceeded for user ID 1.' >&2\nexit 1\n",
    )
    .unwrap();
    let rate_limited = Gh {
        program: rate_limited,
        ..gh_of(&fake)
    };
    let finds_nothing = |gh: &Gh| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.gh = gh.clone();
        setup.kind = Some(LaneKind::new("queued first", |take| {
            match take.queued(&LabelFilter::default())? {
                Took::Nothing(_) => take.claim_first([]),
                claimed => Ok(claimed),
            }
        }));
        let programs = Programs::new().with(KIND, works);
        let (settled, log) =
            support::captured(|| lane::work(&mut setup, &programs, Mode::Once).unwrap());
        assert!(settled.is_empty(), "{settled:?}");
        (setup.watched.found_nothing(), log)
    };
    let signed_out = gh_signed_out_of(&harness, &fake);
    assert!(finds_nothing(&signed_out).0, "the queue is empty");
    queued_from_github(&harness, 1);
    for (gh, event) in [
        (signed_out, "take.queued_issue_passed_over"),
        (rate_limited, "take.queued_issues_wait_out_github"),
    ] {
        let (found_nothing, log) = finds_nothing(&gh);
        assert_eq!(log.named(event).len(), 1, "{event}");
        assert!(!found_nothing, "{event}: an issue is queued");
    }
}
