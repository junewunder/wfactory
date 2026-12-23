#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use os::{JobName, Observed, Os, Systemd};
use support::github::GitHub;
use support::runner::Runner;
use support::trial_case::WAITS;

fn started_by_wf(github: &GitHub) -> Vec<String> {
    logdb::Reader::open(&wf::log_path(&github.world.at("state")), None)
        .unwrap()
        .events(&logdb::Filter {
            name: Some(String::from("os.launch")),
            limit: 100,
            ..logdb::Filter::default()
        })
        .unwrap()
        .iter()
        .map(|event| event.fields["unit"].as_str().unwrap().to_owned())
        .collect()
}

fn goes_from_its_claim_to_main(github: &GitHub) {
    github.works_the_issue();
    github.lands_what_is_finished();
    assert_eq!(github.steps().last(), Some(&"merge"), "{:#}", github.unit());
    assert_eq!(github.greeting_on_main().as_deref(), Some("hello\n"));
}

#[test]
fn an_issue_goes_from_its_claim_to_main_with_every_service_started_by_the_stand_in() {
    let github = GitHub::with_a_ready_issue();
    goes_from_its_claim_to_main(&github);
    let mut started = github.world.stand_in.as_ref().unwrap().started();
    let mut asked = started_by_wf(&github);
    assert!(asked.len() > 3, "{asked:?}");
    asked.sort_unstable();
    started.sort_unstable();
    assert_eq!(
        started, asked,
        "a service wf started that the stand-in does not know was started by the real systemd"
    );
    let services = github.world.stand_in.as_ref().unwrap();
    assert!(
        services.runtime_dir().join("wf/admission.lock").exists(),
        "a test that takes the machine's admission lock waits behind every other wf on it"
    );
}

#[test]
fn an_issue_goes_from_its_claim_to_main_on_the_real_systemd() {
    let github = GitHub::with_a_ready_issue_on_real_systemd();
    goes_from_its_claim_to_main(&github);
    assert!(started_by_wf(&github).len() > 3);
}

#[test]
fn a_session_runs_on_while_its_lane_is_killed_and_the_next_lane_goes_on_with_it() {
    let github = GitHub::with_a_ready_issue();
    let world = &github.world;
    world.worker_first(WAITS);
    world.installs(
        "claude",
        &format!("exec '{}'", world.at("bin/worker").display()),
    );
    let services = world.stand_in.as_ref().unwrap();
    let os = Systemd::new().with_systemctl(services.systemctl());
    let lane = || github.runs(&["lane", "--name", "t", "--once"]);

    let mut killed = Runner::starts(lane());
    killed.wait_until("the session started", || !world.saw().is_empty());
    let started = services.started();
    let session = JobName::new(started.last().unwrap()).unwrap();
    let before = os.observe(&session);
    killed.dies_with_its_lane();

    let pid = |seen: &Observed| match seen {
        Observed::Running { pid, .. } => *pid,
        other => panic!("the session is not running: {other:?}"),
    };
    assert_eq!(pid(&os.observe(&session)), pid(&before));
    std::fs::write(world.at("saw.go"), "").unwrap();
    support::succeeds(lane());
    assert_eq!(
        github.steps(),
        ["claim", "work", "gate", "review", "status", "pull request"],
        "{:#}",
        github.unit()
    );
    assert_eq!(world.saw(), ["started"]);
}
