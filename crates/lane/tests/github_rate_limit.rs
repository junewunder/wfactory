#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use lane::{
    Backoff, Clock, Cx, Gh, GithubCalls, IssueQueue, Issues, LaneKind, Mode, Outcome, Programs,
    Stop, Took, ToolError, VirtualClock, WordsFrom,
};
use machines::github::State as Github;
use machines::unit::State;
use serde_json::json;
use support::Harness;
use tracker::{Tracker, Unit, UnitId, Wait};

const REFUSAL: &str = "GraphQL: API rate limit already exceeded for user ID 1.";
const FIRST_WAIT: Duration = Duration::from_millis(40);

struct FakeGithub {
    dir: PathBuf,
    clock: Arc<VirtualClock>,
}

impl FakeGithub {
    fn new(dir: &Path) -> FakeGithub {
        FakeGithub::on(dir, Arc::new(VirtualClock::new(support::start())))
    }

    fn of(harness: &Harness) -> FakeGithub {
        FakeGithub::on(harness.dir.path(), harness.clock.clone())
    }

    fn on(dir: &Path, clock: Arc<VirtualClock>) -> FakeGithub {
        let dir = dir.join("github");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("calls"), "").unwrap();
        let script = format!(
            "#!/bin/sh\nS='{}'\necho \"$*\" >> \"$S/calls\"\nif [ \"$1 $2\" = \"api rate_limit\" ]; then cat \"$S/rate_limit\" 2>/dev/null; exit 0; fi\nleft=$(cat \"$S/refuse\" 2>/dev/null || echo 0)\nif [ \"$left\" -gt 0 ]; then echo $((left - 1)) > \"$S/refuse\"; echo '{REFUSAL}' >&2; exit 1; fi\ncat \"$S/answer-$1\" 2>/dev/null || echo answered\n",
            dir.display()
        );
        let program = dir.join("gh");
        os::write_program(&program, script).unwrap();
        FakeGithub { dir, clock }
    }

    fn offline(harness: &Harness) -> Self {
        Self::saying(harness, "error connecting to api.github.com")
    }

    fn saying(harness: &Harness, said: &str) -> Self {
        let github = Self::of(harness);
        let program = github.dir.join("gh");
        os::write_program(&program, format!("#!/bin/sh\necho '{said}' >&2\nexit 1\n")).unwrap();
        github
    }

    fn refuses(&self, calls: u32) {
        std::fs::write(self.dir.join("refuse"), calls.to_string()).unwrap();
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("calls"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn file(&self) -> PathBuf {
        self.dir.join("github.json")
    }

    fn known(&self) -> GithubCalls {
        lane::read_github(&self.file())
    }

    fn gh(&self, patience: Duration) -> Gh {
        gh_in(&self.dir, patience, &Gh::on(self.clock.clone()))
    }
}

struct EachCallTakes {
    time: SignedDuration,
    calls: PathBuf,
    besides: VirtualClock,
}

impl EachCallTakes {
    fn in_calls(&self) -> SignedDuration {
        let calls = std::fs::read_to_string(&self.calls).unwrap();
        self.time * i32::try_from(calls.lines().count()).unwrap()
    }
}

impl Clock for EachCallTakes {
    fn now(&self) -> Timestamp {
        self.besides.now() + self.in_calls()
    }

    fn awake(&self) -> SignedDuration {
        self.besides.awake() + self.in_calls()
    }

    fn sleep(&self, duration: SignedDuration) {
        self.besides.sleep(duration);
    }
}

fn gh_in(dir: &Path, patience: Duration, on: &Gh) -> Gh {
    Gh {
        program: dir.join("gh"),
        backoff: Backoff {
            file: Some(dir.join("github.json")),
            first_wait: FIRST_WAIT,
            longest_wait: FIRST_WAIT * 2,
            patience,
            spread: Duration::ZERO,
        },
        ..on.clone()
    }
}

const KEPT: SignedDuration = SignedDuration::from_mins(1);
const QUEUE: IssueQueue = IssueQueue {
    kind: "issue",
    label: "ready",
    repository: |_| Ok(String::from("o/r")),
    prerequisites: None,
    holds: None,
};

impl FakeGithub {
    fn has_an_issue(&self, title: &str) {
        let keeper = json!({"login": "keeper", "__typename": "User"});
        let listed = json!([{"number": 1, "title": title, "state": "OPEN"}]);
        let record = json!({
            "number": 1, "title": title, "state": "OPEN", "labels": {"nodes": []},
            "blockedBy": {"totalCount": 0, "nodes": []},
            "author": keeper, "editor": null, "lastEditedAt": null
        });
        let written = json!({"data": {"viewer": keeper, "repository": {"i1": record}}});
        std::fs::write(self.dir.join("answer-issue"), listed.to_string()).unwrap();
        std::fs::write(self.dir.join("answer-api"), written.to_string()).unwrap();
    }

    fn lists(&self, factory: &Gh) -> (SignedDuration, String) {
        let issues = Issues::new(factory, &self.dir, "o/r");
        let mut listing = QUEUE.listed_to_show(&issues, KEPT).unwrap();
        let age = self.clock.now().duration_since(listing.at);
        (age, listing.issues.remove(0).title)
    }

    fn called(&self) -> [usize; 3] {
        let calls = self.calls();
        ["issue list", "api graphql", "pr view"]
            .map(|asks| calls.iter().filter(|call| call.starts_with(asks)).count())
    }
}

fn a_listing_grows_old_and_a_wait_ends_from(start: Timestamp) {
    let dir = tempfile::tempdir().unwrap();
    let github = FakeGithub::on(dir.path(), Arc::new(VirtualClock::new(start)));
    let factory = |patience| {
        let mut gh = github.gh(patience);
        gh.words_from = WordsFrom::SignedInAccount;
        gh.backoff.first_wait = lane::FIRST_WAIT;
        gh.backoff.longest_wait = lane::LONGEST_WAIT;
        gh
    };
    let (one, other) = (factory(Duration::ZERO), factory(lane::PATIENCE));
    let second = SignedDuration::from_secs(1);
    let old = |age| (age, String::from("old"));

    github.has_an_issue("old");
    assert_eq!(github.lists(&one), old(SignedDuration::ZERO));
    github.has_an_issue("new");
    github.clock.advance(KEPT - second);
    assert_eq!(github.lists(&other), old(KEPT - second), "from {start}");
    assert_eq!(
        github.called(),
        [1, 1, 0],
        "share one listing and its titles"
    );
    github.clock.advance(second);
    let new = (SignedDuration::ZERO, String::from("new"));
    assert_eq!(github.lists(&other), new, "from {start}");
    assert_eq!(github.lists(&one), new, "from {start}");
    assert_eq!(github.called(), [2, 2, 0], "ask again once it is old");

    github.refuses(1);
    let began = github.clock.now();
    let ends = began + SignedDuration::try_from(lane::FIRST_WAIT).unwrap();
    let refused = |gh: &Gh| match gh.run(dir.path(), &VIEW) {
        Err(ToolError::RateLimited { until, .. }) => until,
        answered => panic!("from {start}: {answered:?}"),
    };
    assert_eq!(refused(&one), ends);
    github.clock.sleep(ends.duration_since(began) - second);
    assert_eq!(refused(&factory(Duration::ZERO)), ends);
    assert_eq!(github.called(), [2, 2, 1], "share one wait");
    assert_eq!(other.run(dir.path(), &VIEW).unwrap(), "answered");
    assert_eq!(github.clock.now(), ends, "wait on the clock gh was given");
    assert_eq!(one.run(dir.path(), &VIEW).unwrap(), "answered");
    github.refuses(1);
    assert_eq!(other.run(dir.path(), &VIEW).unwrap(), "answered");
    assert_eq!(github.known().state, Github::Answering);
}

#[test]
fn a_kept_listing_grows_old_and_a_wait_ends_alike_in_any_year() {
    for start in support::long_ago_and_far_ahead() {
        a_listing_grows_old_and_a_wait_ends_from(start);
    }
}

const VIEW: [&str; 3] = ["pr", "view", "1"];

#[test]
fn a_call_github_refuses_for_its_rate_limit_is_made_again_after_each_wait_until_it_is_answered() {
    let dir = tempfile::tempdir().unwrap();
    let github = FakeGithub::new(dir.path());
    github.refuses(2);
    let shown = github
        .gh(Duration::from_secs(30))
        .run(dir.path(), &VIEW)
        .unwrap();
    assert_eq!(shown, "answered");
    assert_eq!(
        github.calls(),
        vec![
            "pr view 1",
            "api rate_limit",
            "pr view 1",
            "api rate_limit",
            "pr view 1"
        ]
    );
    let known = github.known();
    assert_eq!(known.state, Github::Answering);
    let last = known.last.unwrap();
    assert_eq!((last.refusals, last.why.as_str()), (2, REFUSAL));
}

#[test]
fn while_the_machine_backs_off_a_call_with_no_patience_is_refused_without_asking_github() {
    let dir = tempfile::tempdir().unwrap();
    let github = FakeGithub::new(dir.path());
    github.refuses(1);
    let mut impatient = github.gh(Duration::from_secs(30)).impatient();
    impatient.backoff.first_wait = lane::FIRST_WAIT;
    impatient.backoff.longest_wait = lane::LONGEST_WAIT;
    let refused = impatient.run(dir.path(), &VIEW).unwrap_err();
    let ToolError::RateLimited { until, why, .. } = &refused else {
        panic!("{refused:?}");
    };
    assert_eq!(why, REFUSAL);
    assert_eq!(github.calls(), vec!["pr view 1", "api rate_limit"]);
    let known = github.known();
    assert_eq!(known.state, Github::BackingOff);
    assert_eq!(known.last.as_ref().unwrap().until, *until);
    let another_process = github.gh(Duration::ZERO);
    let again = another_process.run(dir.path(), &VIEW).unwrap_err();
    assert!(
        matches!(&again, ToolError::RateLimited { until: same, .. } if same == until),
        "{again:?}"
    );
    assert_eq!(github.calls().len(), 2, "{:?}", github.calls());
    assert!(lane::Error::from(again).is_githubs_rate_limit());
    github.clock.sleep(until.duration_since(github.clock.now()));
    assert_eq!(another_process.run(dir.path(), &VIEW).unwrap(), "answered");
    assert_eq!(github.calls().len(), 3);
    assert_eq!(github.known().state, Github::Answering);
}

#[test]
fn a_call_still_refused_when_its_patience_is_spent_gives_up_and_names_the_wait() {
    let dir = tempfile::tempdir().unwrap();
    let github = FakeGithub::new(dir.path());
    github.refuses(1000);
    let patience = FIRST_WAIT * 4;
    let refused = github.gh(patience).run(dir.path(), &VIEW).unwrap_err();
    assert!(
        matches!(refused, ToolError::RateLimited { .. }),
        "{refused:?}"
    );
    let said = refused.to_string();
    assert!(
        said.contains("for its rate limit") && said.contains(REFUSAL) && said.contains("until"),
        "{said}"
    );
    let views = github
        .calls()
        .iter()
        .filter(|call| *call == "pr view 1")
        .count();
    assert!((2..=4).contains(&views), "{:?}", github.calls());
}

#[test]
fn a_refused_call_slower_than_its_wait_spends_the_patience_and_gives_up() {
    let dir = tempfile::tempdir().unwrap();
    let github = FakeGithub::new(dir.path());
    let calls = github.dir.join("calls");
    os::write_program(
        github.dir.join("gh"),
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nif [ \"$1 $2\" = \"api rate_limit\" ]; then exit 0; fi\necho '{REFUSAL}' >&2\nexit 1\n",
            calls.display()
        ),
    )
    .unwrap();
    let slow = Gh::on(EachCallTakes {
        time: SignedDuration::from_millis(100),
        calls,
        besides: VirtualClock::new(support::start()),
    });
    let refused = gh_in(&github.dir, FIRST_WAIT * 4, &slow)
        .run(dir.path(), &VIEW)
        .unwrap_err();
    assert!(
        matches!(refused, ToolError::RateLimited { .. }),
        "{refused:?}"
    );
    let views = github
        .calls()
        .iter()
        .filter(|call| *call == "pr view 1")
        .count();
    assert!((1..=2).contains(&views), "{:?}", github.calls());
}

#[test]
fn a_failure_that_is_not_the_rate_limit_is_returned_as_it_is_and_begins_no_back_off() {
    let dir = tempfile::tempdir().unwrap();
    let github = FakeGithub::new(dir.path());
    os::write_program(
        github.dir.join("gh"),
        "#!/bin/sh\necho 'no pull requests found' >&2\nexit 1\n",
    )
    .unwrap();
    let gh = github.gh(Duration::from_secs(30));
    let ran = gh.ran(dir.path(), &VIEW).unwrap();
    assert_eq!(ran.code, Some(1));
    let failed = gh.run(dir.path(), &VIEW).unwrap_err();
    assert!(matches!(failed, ToolError::Failed { .. }), "{failed:?}");
    let failed = lane::Error::from(failed);
    assert!(!failed.is_githubs_rate_limit() && !failed.says_nothing_about_the_work());
    assert!(!github.file().exists());
}

fn asks_github(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let gh = gh_in(Path::new(&unit.body), Duration::ZERO, cx.gh());
    let shown = gh
        .run(Path::new(&unit.body), &VIEW)
        .map_err(lane::Error::from)?;
    Ok(Outcome::finished(shown))
}

#[test]
fn a_refused_token_is_replaced_once_and_a_second_refusal_costs_no_attempt() {
    for accepts_replacement in [true, false] {
        let harness = Harness::new();
        let github = FakeGithub::of(&harness);
        let token = github.dir.join("get-token");
        os::write_program(
            &token,
            r#"#!/bin/sh
echo token >> "$1/calls"
if [ -f "$1/asked" ]; then echo synthetic-new; else touch "$1/asked"; echo synthetic-old; fi
"#,
        )
        .unwrap();
        os::write_program(
            github.dir.join("gh"),
            r#"#!/bin/sh
echo "$*" >> calls
if [ "$GH_TOKEN" = synthetic-new ] && [ -f accept ]; then echo answered; exit 0; fi
echo "gh: Bad credentials (HTTP 401) $GH_TOKEN" >&2
exit 1
"#,
        )
        .unwrap();
        if accepts_replacement {
            std::fs::write(github.dir.join("accept"), "").unwrap();
        }
        let unit = add(&harness, &github);
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.gh.token_command = Some(vec![
            token.display().to_string(),
            github.dir.display().to_string(),
        ]);
        let programs = Programs::new().with("unit", asks_github);
        let settled = lane::work(&mut setup, &programs, Mode::Once).unwrap();
        assert_eq!(github.calls(), ["token", "pr view 1", "token", "pr view 1"]);
        if accepts_replacement {
            assert!(
                matches!(&settled[0].ended, Ok(Outcome::Finished {note, ..}) if note == "answered")
            );
        } else {
            let why = tracker::not_counted(store.sql().unwrap(), unit, 1)
                .unwrap()
                .expect("release a unit without charging it for a refused GitHub sign-in");
            assert!(
                why.contains("sign-in") && !why.contains("synthetic-"),
                "{why}"
            );
            let (_, transitions) = Tracker::new(&mut store).show(unit).unwrap();
            assert_eq!(
                transitions.last().unwrap().cause,
                tracker::Cause::ProviderSignIn
            );
        }
    }
}

#[test]
fn a_broken_token_command_never_falls_back_to_the_operator_or_reports_its_output() {
    let dir = tempfile::tempdir().unwrap();
    let github = FakeGithub::new(dir.path());
    let mut gh = github.gh(Duration::ZERO);
    let token = dir.path().join("get-token");
    gh.token_command = Some(vec![token.display().to_string()]);
    for script in [
        "exit 0",
        "echo synthetic-token; exit 1",
        "echo synthetic-token; echo extra",
    ] {
        os::write_program(
            &token,
            format!("#!/bin/sh\necho synthetic-token >&2\n{script}\n"),
        )
        .unwrap();
        let error = gh.run(dir.path(), &VIEW).unwrap_err();
        assert!(matches!(error, ToolError::SignIn { .. }));
        assert!(!format!("{error:?} {error}").contains("synthetic-token"));
        assert!(github.calls().is_empty());
    }
}

fn add(harness: &Harness, github: &FakeGithub) -> UnitId {
    Tracker::new(&mut harness.store())
        .add(
            "read the pull request",
            &github.dir.display().to_string(),
            "unit",
            harness.clock.now(),
        )
        .unwrap()
}

#[test]
fn attempts_githubs_rate_limit_ended_are_released_without_counting_so_the_unit_is_not_made_stuck() {
    let harness = Harness::new();
    let github = FakeGithub::of(&harness);
    github.refuses(3);
    let unit = add(&harness, &github);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.max_attempts = 3;
    let programs = Programs::new().with("unit", asks_github);
    let mut settled = Vec::new();
    for _ in 0..200 {
        settled.extend(lane::work(&mut setup, &programs, Mode::Once).unwrap());
        if settled.last().unwrap().ended.is_ok() {
            break;
        }
        harness
            .clock
            .advance(SignedDuration::try_from(FIRST_WAIT / 4).unwrap());
    }
    drop(store);
    let (answered, refused) = settled.split_last().unwrap();
    assert!(
        matches!(&answered.ended, Ok(Outcome::Finished { note, .. }) if note == "answered"),
        "{answered:?}"
    );
    assert!(refused.len() >= 3, "{refused:?}");
    for released in refused {
        assert!(
            matches!(&released.ended, Err(Stop::Broken(error)) if error.is_githubs_rate_limit()),
            "{released:?}"
        );
    }
    let (found, transitions) = Tracker::new(&mut harness.store()).show(unit).unwrap();
    assert_eq!(
        transitions
            .iter()
            .find(|t| t.event == machines::unit::Event::Release)
            .unwrap()
            .cause,
        tracker::Cause::GithubRateLimit
    );
    assert_eq!(found.state, State::Done);
    let attempts = u32::try_from(settled.len()).unwrap();
    assert_eq!(found.attempt, attempts);
    let store = harness.store();
    assert_eq!(
        tracker::counted_attempts(store.sql().unwrap(), unit, attempts).unwrap(),
        1
    );
    let why = tracker::not_counted(store.sql().unwrap(), unit, 1)
        .unwrap()
        .unwrap();
    assert!(why.contains(REFUSAL), "{why}");
    assert_eq!(
        github
            .calls()
            .iter()
            .filter(|call| *call == "pr view 1")
            .count(),
        4,
        "{:?}",
        github.calls()
    );
}

#[test]
fn a_listing_github_refuses_gives_up_at_once_whatever_its_gh_and_asks_nothing_more_meanwhile() {
    let harness = Harness::new();
    let github = FakeGithub::of(&harness);
    github.refuses(1);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut patient = github.gh(lane::PATIENCE);
    patient.backoff.first_wait = lane::FIRST_WAIT;
    patient.backoff.longest_wait = lane::LONGEST_WAIT;
    setup.kind = Some(LaneKind::new("issues", move |take| {
        Issues::new(&patient, take.checkout(), "o/r").list("is:open")?;
        Ok(Took::Nothing(Wait::Empty))
    }));
    let (_, log) = support::captured(|| {
        for _ in 0..3 {
            let settled = lane::work(&mut setup, &Programs::new(), Mode::Once).unwrap();
            assert!(settled.is_empty(), "{settled:?}");
        }
    });
    assert_eq!(log.named("gh.rate_limited").len(), 1);
    let waits = log.named("gh.waits_out_rate_limit");
    assert!(waits.is_empty(), "give up the listing at once: {waits:?}");
    let calls = github.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[0].starts_with("issue list "), "{calls:?}");
    assert_eq!(calls[1], "api rate_limit");
    assert_eq!(github.known().state, Github::BackingOff);
}

fn issue_step(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let gh = gh_in(Path::new(&unit.body), Duration::ZERO, cx.gh());
    let issues = Issues::new(&gh, &workspace.path, "o/r");
    let run = match unit.title.as_str() {
        "view" => issues.view_step(1),
        "comment" => issues.comment_step(1, "working"),
        "close" => issues.close_step(1, "done"),
        _ => unreachable!(),
    };
    let ran = cx.run(&workspace, run)?;
    Ok(Outcome::HandedBack {
        why: ran.how.to_string(),
    })
}

#[test]
fn a_refused_issue_step_shares_the_wait_and_releases_the_attempt_without_counting() {
    let harness = Harness::new();
    let github = FakeGithub::of(&harness);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.max_attempts = 1;
    setup.settings.gh = github.gh(Duration::ZERO);
    setup.settings.gh.backoff.first_wait = Duration::from_secs(60);
    setup.settings.gh.backoff.longest_wait = Duration::from_secs(60);
    let issues = Issues::new(&setup.settings.gh, &harness.root, "o/r");
    for (verb, run) in [
        ("view", issues.view_step(1)),
        ("comment", issues.comment_step(1, "working")),
        ("close", issues.close_step(1, "done")),
    ] {
        harness.check_does(&run.command.join(" "), |spec| {
            std::fs::write(&spec.output, REFUSAL).unwrap();
            vec![support::exited(1)]
        });
        let id = Tracker::new(setup.store)
            .add(
                verb,
                github.dir.to_str().unwrap(),
                "unit",
                harness.clock.now(),
            )
            .unwrap();
        for _ in 0..2 {
            let claim = harness.claim_next("lane");
            assert_eq!(claim.unit.id, id);
            let settled = lane::run(&mut setup, issue_step, &claim);
            assert!(
                matches!(&settled.ended, Err(Stop::Broken(error)) if error.is_githubs_rate_limit()),
                "release a refused {verb} without counting it: {settled:?}"
            );
            assert_eq!(harness.unit(&claim).state, State::Queued);
            assert_eq!(
                tracker::counted_attempts(setup.store.sql().unwrap(), id, claim.attempt).unwrap(),
                0
            );
        }
        assert_eq!(github.known().state, Github::BackingOff);
        assert_eq!(
            harness
                .os
                .starts()
                .iter()
                .filter(|spec| spec.command == run.command)
                .count(),
            1,
            "do not start another {verb} job during the wait"
        );
        std::fs::remove_file(github.file()).unwrap();
        Tracker::new(setup.store)
            .drop_unit(id, "next case", harness.clock.now())
            .unwrap();
    }
    assert_eq!(github.calls(), vec!["api rate_limit"; 3]);
}

const UNANSWERED: [&str; 2] = [
    "HTTP 502: Bad Gateway (https://api.github.com/graphql)",
    "error connecting to api.github.com\ncheck your internet connection or https://githubstatus.com",
];
const VERBS: [&str; 3] = ["view", "comment", "close"];

fn started_issue_step(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let gh = gh_in(Path::new(&unit.body), Duration::ZERO, cx.gh());
    let run = Issues::new(&gh, &workspace.path, "o/r").view_step(1);
    let started = cx.start(&workspace, run)?;
    let woke = cx.wait_on(lane::Wait::on([started.on()]))?;
    Ok(Outcome::HandedBack {
        why: format!("{:?}", started.ran(&woke)),
    })
}

fn running() -> os::Observed {
    os::Observed::Running {
        pid: 7,
        memory_in_use: None,
    }
}

fn stopped_by_the_os_at_its_limit() -> os::Observed {
    let os::Observed::Ended(end) = support::exited(143) else {
        unreachable!()
    };
    os::Observed::Ended(os::End {
        timed_out: true,
        ..end
    })
}

fn signed_in_job(run: &lane::Run) -> String {
    format!(
        "{} {} {}",
        os::executable().unwrap().display(),
        lane::GITHUB_JOB,
        run.command[1..].join(" ")
    )
}

fn an_unanswered_job_is_not_counted(
    program: lane::Program,
    verb: &str,
    token_command: Option<Vec<String>>,
    says: &'static str,
    then: Vec<os::Observed>,
    expected: &str,
) {
    let harness = Harness::new();
    let github = FakeGithub::of(&harness);
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.max_attempts = 1;
    setup.settings.poll = SignedDuration::from_mins(1);
    setup.settings.gh = github.gh(Duration::ZERO);
    setup.settings.gh.token_command = token_command;
    let issues = Issues::new(&setup.settings.gh, &harness.root, "o/r");
    let run = match verb {
        "view" => issues.view_step(1),
        "comment" => issues.comment_step(1, "working"),
        "close" => issues.close_step(1, "done"),
        _ => unreachable!(),
    };
    harness
        .os
        .on_stop(|_| Some(support::ended(os::How::Signaled { signal: 15 })));
    let clock = harness.clock.clone();
    let command = match setup.settings.gh.token_command {
        Some(_) => signed_in_job(&run),
        None => run.command.join(" "),
    };
    harness.check_does(&command, move |spec| {
        std::fs::write(&spec.output, says).unwrap();
        if then == [stopped_by_the_os_at_its_limit()] {
            clock.advance(lane::ISSUE_COMMAND_LIMIT);
        }
        then.clone()
    });
    let id = Tracker::new(setup.store)
        .add(
            verb,
            github.dir.to_str().unwrap(),
            "unit",
            harness.clock.now(),
        )
        .unwrap();
    let claim = harness.claim_next("lane");
    let settled = lane::run(&mut setup, program, &claim);
    assert!(
        matches!(&settled.ended, Err(Stop::Broken(error)) if error.unanswered().as_deref() == Some(expected)),
        "{verb} saying {says:?}: {settled:?}"
    );
    assert_eq!(harness.unit(&claim).state, State::Queued);
    let (_, transitions) = Tracker::new(setup.store).show(id).unwrap();
    assert_eq!(transitions.last().unwrap().cause, tracker::Cause::Network);
    assert_eq!(
        tracker::counted_attempts(setup.store.sql().unwrap(), id, claim.attempt).unwrap(),
        0
    );
    let outage = lane::read_github(&lane::outage_file(&github.file()));
    assert_eq!(outage.state, Github::BackingOff);
    assert_eq!(outage.last.unwrap().why, expected);
    assert!(!github.file().exists(), "an outage is no rate limit");
}

#[test]
fn an_issue_step_github_leaves_unanswered_begins_a_wait_and_is_not_counted() {
    for verb in VERBS {
        for says in UNANSWERED {
            an_unanswered_job_is_not_counted(
                issue_step,
                verb,
                None,
                says,
                vec![support::exited(1)],
                says.lines().next().unwrap(),
            );
        }
        an_unanswered_job_is_not_counted(
            issue_step,
            verb,
            None,
            "",
            vec![running()],
            &lane::past_its_limit(lane::ISSUE_COMMAND_LIMIT),
        );
    }
}

#[test]
fn a_signed_in_issue_step_can_outlast_a_direct_call_but_costs_no_attempt_at_its_limit() {
    let dir = tempfile::tempdir().unwrap();
    let github = FakeGithub::new(dir.path());
    let mut gh = github.gh(Duration::ZERO);
    gh.limit = Duration::from_millis(250);
    gh.token_command = Some(vec!["echo".into(), "synthetic-token".into()]);
    os::write_program(
        &gh.program,
        r#"#!/bin/sh
test "$GH_TOKEN" = synthetic-token || exit 1
exec sleep 0.5
"#,
    )
    .unwrap();
    let run = Issues::new(&gh, dir.path(), "o/r").comment_step(1, "working");
    let args = run.command[1..]
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    assert!(matches!(
        gh.ran(dir.path(), &args),
        Err(ToolError::TimedOut { .. })
    ));
    let ran = lane::run_github_job(&gh, &args).expect("let the issue job enforce its own limit");
    assert_eq!(ran.code, Some(0));
    an_unanswered_job_is_not_counted(
        issue_step,
        "comment",
        gh.token_command,
        "",
        vec![running()],
        &lane::past_its_limit(lane::ISSUE_COMMAND_LIMIT),
    );
}

#[test]
fn a_started_gh_job_github_leaves_unanswered_begins_a_wait_and_is_not_counted() {
    for says in UNANSWERED {
        an_unanswered_job_is_not_counted(
            started_issue_step,
            "view",
            None,
            says,
            vec![support::exited(1)],
            says.lines().next().unwrap(),
        );
    }
    an_unanswered_job_is_not_counted(
        started_issue_step,
        "view",
        None,
        "",
        vec![stopped_by_the_os_at_its_limit()],
        &lane::past_its_limit(lane::ISSUE_COMMAND_LIMIT),
    );
}

#[test]
fn a_gh_job_that_watches_a_run_past_its_limit_or_quotes_an_outage_early_is_left_to_the_program() {
    let harness = Harness::new();
    let github = FakeGithub::of(&harness);
    let claim = harness.claim("watch a run");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.poll = SignedDuration::from_mins(1);
    setup.settings.gh = github.gh(Duration::ZERO);
    harness
        .os
        .on_stop(|_| Some(support::ended(os::How::Signaled { signal: 15 })));
    let limit = lane::ISSUE_COMMAND_LIMIT;
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    for (command, says, then, how) in [
        (
            "gh run watch 7",
            "",
            running(),
            lane::HowItRan::TimedOut { limit },
        ),
        (
            "gh pr checks 1 --watch",
            "",
            running(),
            lane::HowItRan::TimedOut { limit },
        ),
        (
            "gh run view 7 --log --exit-status",
            "test: HTTP 502\none\ntwo\nthree\n",
            support::exited(1),
            lane::HowItRan::Exited { code: 1 },
        ),
    ] {
        harness.check_does(command, move |spec| {
            std::fs::write(&spec.output, says).unwrap();
            vec![then.clone()]
        });
        let run = lane::Run {
            name: String::from("watch"),
            command: command.split(' ').map(str::to_owned).collect(),
            time_limit: limit,
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
        };
        assert_eq!(cx.run(&workspace, run).unwrap().how, how, "{command}");
    }
}

fn gather_from_github(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let gh = gh_in(Path::new(&unit.body), Duration::ZERO, cx.gh());
    cx.gather(&workspace, "pr", |tree| {
        gh.run(&tree.path, &VIEW)
            .map_err(|error| format!("reading the pull request: {error}"))
    })?;
    Ok(Outcome::finished("gathered"))
}

#[test]
fn a_handled_network_error_does_not_classify_the_closures_own_words() {
    let harness = Harness::new();
    let github = FakeGithub::offline(&harness);
    add(&harness, &github);
    let claim = harness.claim_next("lane");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let unrelated = cx.gather(&workspace, "local", |tree| {
        github
            .gh(Duration::ZERO)
            .run(&tree.path, &VIEW)
            .unwrap_err();
        Err("error connecting to api.github.com")
    });
    assert!(matches!(
        unrelated,
        Err(Stop::GatherFailed {
            cause: tracker::Cause::Named(_),
            ..
        })
    ));
}

#[test]
fn a_gather_github_leaves_unanswered_is_neither_journaled_as_a_failure_nor_counted() {
    for said in [
        "error connecting to api.github.com",
        "HTTP 502: Bad Gateway (https://api.github.com/graphql)",
    ] {
        let harness = Harness::new();
        let github = FakeGithub::saying(&harness, said);
        let id = add(&harness, &github);
        let claim = harness.claim_next("lane");
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.max_attempts = 1;
        let settled = lane::run(&mut setup, gather_from_github, &claim);
        assert!(
            matches!(&settled.ended, Err(Stop::Broken(error)) if error.unanswered().as_deref() == Some(said)),
            "pass the failure through gather: {settled:?}"
        );
        assert_eq!(harness.unit(&claim).state, State::Queued);
        let (_, transitions) = Tracker::new(&mut store).show(id).unwrap();
        assert_eq!(transitions.last().unwrap().cause, tracker::Cause::Network);
        assert_eq!(
            tracker::counted_attempts(store.sql().unwrap(), id, 1).unwrap(),
            0
        );
        assert!(
            support::effects(&harness)
                .iter()
                .any(|(_, _, kind, finished)| kind == "gather" && !finished)
        );
    }
}

fn gather_from_a_silent_github(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let gh = Gh {
        limit: Duration::from_millis(200),
        ..gh_in(Path::new(&unit.body), Duration::ZERO, cx.gh())
    };
    cx.gather(&workspace, "pr", |tree| gh.run(&tree.path, &VIEW))?;
    Ok(Outcome::finished("gathered"))
}

#[test]
fn a_gather_whose_gh_call_hangs_is_not_counted() {
    let harness = Harness::new();
    let github = FakeGithub::of(&harness);
    os::write_program(github.dir.join("gh"), "#!/bin/sh\nexec sleep 60\n").unwrap();
    let id = add(&harness, &github);
    let claim = harness.claim_next("lane");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.max_attempts = 1;
    let settled = lane::run(&mut setup, gather_from_a_silent_github, &claim);
    assert!(
        matches!(&settled.ended, Err(Stop::Broken(error)) if error.unanswered().is_some()),
        "{settled:?}"
    );
    assert_eq!(harness.unit(&claim).state, State::Queued);
    let (_, transitions) = Tracker::new(&mut store).show(id).unwrap();
    assert_eq!(transitions.last().unwrap().cause, tracker::Cause::Network);
    assert_eq!(
        tracker::counted_attempts(store.sql().unwrap(), id, 1).unwrap(),
        0
    );
}

#[test]
fn a_refused_gather_is_neither_journaled_as_a_failure_nor_counted() {
    let harness = Harness::new();
    let github = FakeGithub::of(&harness);
    github.refuses(1);
    let id = add(&harness, &github);
    let claim = harness.claim_next("lane");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.max_attempts = 1;
    let settled = lane::run(&mut setup, gather_from_github, &claim);
    assert!(
        matches!(&settled.ended, Err(Stop::Broken(error)) if error.is_githubs_rate_limit()),
        "pass the refusal through gather: {settled:?}"
    );
    assert_eq!(harness.unit(&claim).state, State::Queued);
    assert_eq!(
        tracker::counted_attempts(store.sql().unwrap(), id, 1).unwrap(),
        0
    );
    assert!(
        support::effects(&harness)
            .iter()
            .any(|(_, _, kind, finished)| kind == "gather" && !finished)
    );
}

#[test]
fn only_a_failed_gh_job_that_says_it_was_refused_starts_a_wait() {
    let harness = Harness::new();
    let github = FakeGithub::of(&harness);
    let claim = harness.claim("read a pull request");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.gh = github.gh(Duration::ZERO);
    let mut run = lane::Run {
        name: String::from("read"),
        command: vec![
            String::new(),
            String::from("pr"),
            String::from("view"),
            String::from("1"),
        ],
        time_limit: lane::ISSUE_COMMAND_LIMIT,
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    };
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    for (program, code, output) in [
        ("another-tool", 1, REFUSAL),
        ("gh", 0, REFUSAL),
        ("gh", 1, "could not connect"),
    ] {
        run.command[0] = program.to_owned();
        harness.check_does(&run.command.join(" "), move |spec| {
            std::fs::write(&spec.output, output).unwrap();
            vec![support::exited(code)]
        });
        let ran = cx.run(&workspace, run.clone()).unwrap();
        assert_eq!(ran.how, lane::HowItRan::Exited { code });
        assert!(
            !github.file().exists(),
            "let the program judge {program} returning {code}"
        );
    }
}

#[test]
fn a_gather_can_handle_a_refusal_and_fail_for_another_reason() {
    let harness = Harness::new();
    let github = FakeGithub::of(&harness);
    github.refuses(1);
    let claim = harness.claim("gather a reference");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let failed = cx.gather(&workspace, "notes", |tree| {
        let error = github
            .gh(Duration::ZERO)
            .run(&tree.path, &VIEW)
            .unwrap_err();
        assert!(matches!(error, ToolError::RateLimited { .. }));
        Err("the local file about the rate limit is missing")
    });
    assert!(
        matches!(failed, Err(Stop::GatherFailed { .. })),
        "keep the real gather failure: {failed:?}"
    );
}

#[test]
fn a_wait_recognizes_a_refused_gh_job_even_when_its_start_step_replays() {
    let harness = Harness::new();
    let github = FakeGithub::of(&harness);
    let claim = harness.claim("read an issue");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.gh = github.gh(Duration::ZERO);
    let run = Issues::new(&setup.settings.gh, &harness.root, "o/r").view_step(1);
    harness.check_does(&run.command.join(" "), |spec| {
        std::fs::write(
            &spec.output,
            format!("{REFUSAL}\n{}", support::and_more(0..500)),
        )
        .unwrap();
        vec![support::exited(1)]
    });
    let start = |cx: &mut Cx<'_>| {
        let workspace = cx.workspace().unwrap();
        cx.start(&workspace, run.clone()).unwrap()
    };
    let started = start(&mut Cx::new(&mut setup, &claim));
    let mut replay = Cx::new(&mut setup, &claim);
    assert_eq!(start(&mut replay), started);
    let result = replay.wait_on(lane::Wait::on([started.on()]));
    assert!(
        matches!(&result, Err(Stop::Broken(error)) if error.is_githubs_rate_limit()),
        "pass the refusal back from the wait: {result:?}"
    );
    assert_eq!(harness.os.starts().len(), 1);
    assert_eq!(github.calls(), ["api rate_limit"]);
}

#[test]
fn a_gh_step_waiting_for_memory_checks_again_for_a_refusal_before_it_starts() {
    let harness = Harness::new();
    let github = FakeGithub::of(&harness);
    let claim = harness.claim("read an issue");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.gh = github.gh(Duration::ZERO);
    setup.settings.gh.backoff.first_wait = Duration::from_secs(60);
    setup.settings.gh.backoff.longest_wait = Duration::from_secs(60);
    let mut run = Issues::new(&setup.settings.gh, &harness.root, "o/r").view_step(1);
    run.memory_needed = Some(10 << 30);
    harness.check_ends(&run.command.join(" "), vec![support::exited(0)]);
    let os = harness.os.clone();
    os.set_available(os::Memory::Known { bytes: 5 << 30 });
    let gh = setup.settings.gh.clone();
    github.refuses(1);
    harness.clock.on_sleep(move |_| {
        let _ = gh.run(&github.dir, &VIEW);
        os.set_available(os::Memory::Known { bytes: 20 << 30 });
    });
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let result = cx.run(&workspace, run);
    assert!(
        matches!(&result, Err(Stop::Broken(error)) if error.is_githubs_rate_limit()),
        "check for a new wait before starting the job: {result:?}"
    );
    assert!(harness.os.starts().is_empty());
    assert!(
        tracker::open_lane_waits(store.sql().unwrap())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_remote_on_an_enterprise_server_uses_the_configured_token() {
    let harness = Harness::new();
    let github = FakeGithub::of(&harness);
    let mut gh = github.gh(Duration::ZERO);
    support::git(
        &harness.root,
        &[
            "remote",
            "add",
            "enterprise",
            "https://git.example.test/o/r.git",
        ],
    );
    let host = gh.host_of(&harness.root, "enterprise").unwrap();
    assert_eq!(host, "git.example.test");
    os::write_program(
        &gh.program,
        r#"#!/bin/sh
test "$GH_ENTERPRISE_TOKEN" = synthetic-enterprise || exit 1
echo "$GH_ENTERPRISE_TOKEN" >&2
echo "signed in on $4"
"#,
    )
    .unwrap();
    gh.token_command = Some(vec!["echo".into(), "synthetic-enterprise".into()]);
    let ran = gh
        .ran(&harness.root, &["api", "user", "--hostname", &host])
        .unwrap();
    assert_eq!(ran.code, Some(0), "provide GH_ENTERPRISE_TOKEN to gh");
    assert_eq!(ran.stdout.trim(), "signed in on git.example.test");
    assert!(!ran.stderr.contains("synthetic-enterprise"));
}

#[test]
fn a_started_issue_step_refused_twice_reports_a_sign_in_error_even_on_replay() {
    let harness = Harness::new();
    let github = FakeGithub::of(&harness);
    let claim = harness.claim("close an issue");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.gh = github.gh(Duration::ZERO);
    setup.settings.gh.token_command = Some(vec!["get-token".into()]);
    let run = Issues::new(&setup.settings.gh, &harness.root, "o/r").close_step(1, "done");
    let command = signed_in_job(&run);
    harness.check_does(&command, |_| vec![support::exited(4)]);
    let start = |cx: &mut Cx<'_>| {
        let workspace = cx.workspace().unwrap();
        cx.start(&workspace, run.clone()).unwrap()
    };
    let started = start(&mut Cx::new(&mut setup, &claim));
    let mut replay = Cx::new(&mut setup, &claim);
    assert_eq!(start(&mut replay), started);
    let waited = replay.wait_on(lane::Wait::on([started.on()]));
    assert!(
        matches!(
            &waited,
            Err(Stop::Broken(lane::Error::Tool(ToolError::SignIn { .. })))
        ),
        "report the GitHub sign-in failure to the program: {waited:?}"
    );
}
