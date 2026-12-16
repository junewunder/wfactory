#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use lane::{
    Backoff, Clock, Cx, Gh, GithubCalls, Issues, LaneKind, Mode, Outcome, Programs, Stop, Took,
    ToolError,
};
use machines::github::State as Github;
use machines::unit::State;
use support::Harness;
use tracker::{Tracker, Unit, UnitId, Wait};

const REFUSAL: &str = "GraphQL: API rate limit already exceeded for user ID 1.";
const FIRST_WAIT: Duration = Duration::from_millis(40);

struct FakeGithub {
    dir: PathBuf,
}

impl FakeGithub {
    fn new(dir: &Path) -> FakeGithub {
        let dir = dir.join("github");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("calls"), "").unwrap();
        let script = format!(
            "#!/bin/sh\nS='{}'\necho \"$*\" >> \"$S/calls\"\nif [ \"$1 $2\" = \"api rate_limit\" ]; then cat \"$S/rate_limit\" 2>/dev/null; exit 0; fi\nleft=$(cat \"$S/refuse\" 2>/dev/null || echo 0)\nif [ \"$left\" -gt 0 ]; then echo $((left - 1)) > \"$S/refuse\"; echo '{REFUSAL}' >&2; exit 1; fi\necho answered\n",
            dir.display()
        );
        let program = dir.join("gh");
        std::fs::write(&program, script).unwrap();
        let mut permissions = std::fs::metadata(&program).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(&program, permissions).unwrap();
        FakeGithub { dir }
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
        gh_in(&self.dir, patience)
    }
}

fn gh_in(dir: &Path, patience: Duration) -> Gh {
    Gh {
        program: dir.join("gh"),
        backoff: Backoff {
            file: Some(dir.join("github.json")),
            first_wait: FIRST_WAIT,
            longest_wait: FIRST_WAIT * 2,
            patience,
            spread: Duration::ZERO,
        },
        ..Gh::default()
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
    let impatient = github.gh(Duration::from_secs(30)).impatient();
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
    std::thread::sleep(FIRST_WAIT + Duration::from_millis(20));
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
fn a_failure_that_is_not_the_rate_limit_is_returned_as_it_is_and_begins_no_back_off() {
    let dir = tempfile::tempdir().unwrap();
    let github = FakeGithub::new(dir.path());
    std::fs::write(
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

fn asks_github(_cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let gh = gh_in(Path::new(&unit.body), Duration::ZERO);
    let shown = gh
        .run(Path::new(&unit.body), &VIEW)
        .map_err(lane::Error::from)?;
    Ok(Outcome::Finished { note: shown })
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
    let github = FakeGithub::new(harness.dir.path());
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
        std::thread::sleep(FIRST_WAIT / 4);
    }
    drop(store);
    let (answered, refused) = settled.split_last().unwrap();
    assert!(
        matches!(&answered.ended, Ok(Outcome::Finished { note }) if note == "answered"),
        "{answered:?}"
    );
    assert!(refused.len() >= 3, "{refused:?}");
    for released in refused {
        assert!(
            matches!(&released.ended, Err(Stop::Broken(error)) if error.is_githubs_rate_limit()),
            "{released:?}"
        );
    }
    let (found, _) = Tracker::new(&mut harness.store()).show(unit).unwrap();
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
    let github = FakeGithub::new(harness.dir.path());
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
