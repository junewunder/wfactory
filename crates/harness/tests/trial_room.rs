#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;

use serde_json::Value;
use support::runner::Runner;
use support::trial_case::{Case, GREETS_THE_WORLD, files_in, logged};
use support::{EDITED, answers, succeeds};

const ONE_PLACE: &str = "memory_reserve = 0\n[slots]\nfull-check = 1\n";

fn in_a_trial(check: &str) -> bool {
    check.contains("/trial-worlds/")
}

fn waits_for_the_place(state: &Path) -> bool {
    let logged_so_far = logdb::Reader::open(&wf::log_path(state), None).and_then(|reader| {
        reader.events(&logdb::Filter {
            name: Some("job.waits_for_room".to_owned()),
            limit: 100,
            ..Default::default()
        })
    });
    logged_so_far.is_ok_and(|waits| {
        waits.iter().any(|wait| {
            let why = wait.fields["why"].as_str().unwrap();
            why.contains("the slot full-check is full")
        })
    })
}

fn waited(trial: &Value) -> i64 {
    trial["waited_for_room_ms"].as_i64().unwrap()
}

#[test]
fn two_trials_and_a_lane_with_one_place_run_one_full_check_at_a_time() {
    let case = Case::whose_pull_request_waits_to_land("development");
    let world = &case.github.world;
    let [seen, go] = ["saw", "looked"].map(|name| world.at(name));
    std::fs::write(world.at("config/wf/machine.toml"), ONE_PLACE).unwrap();
    world.worker_first(GREETS_THE_WORLD);
    world.gate_first(&format!(
        r#"if [ "$*" = '--locked xtask check' ] && [ -f {EDITED} ]; then
  echo 'failed test: made up, so the lane has a pull request to repair'
  exit 1
fi
if [ "$*" = 'xtask check' ]; then
  echo "began $PWD" >> '{seen}'
  case "$PWD" in
    */trial-worlds/*) go='{go}'; {let_go} ;;
    *) sleep 1 ;;
  esac
  echo "ended $PWD" >> '{seen}'
fi"#,
        seen = seen.display(),
        go = go.display(),
        let_go = test_services::wait_in_sh!(until r#"[ -f "$go" ] || [ ! -d "${go%/*}" ]"#, "the test to let the check of a trial go on"),
    ));
    case.github.another_change_lands();
    succeeds(case.command(&["stack-lander", "--once"]));
    succeeds(case.command(&["schedule", "run", "probes"]));
    let mut trials = ["1", "2"].map(|repeat| Runner::starts(case.runs(&["--repeat", repeat])));
    trials[0].wait_until("a trial's full check began", || {
        world.saw().iter().any(|check| in_a_trial(check))
    });
    let mut lane = Runner::starts(case.command(&["lane", "--name", "t", "--once"]));
    lane.wait_until("the other trial waited for the place", || {
        files_in(&case.worlds())
            .iter()
            .any(|trial| waits_for_the_place(&trial.join("world/state")))
    });
    lane.wait_until("the lane waited for the place", || {
        waits_for_the_place(&world.at("state"))
    });

    let room = answers(case.command(&["--json", "job", "room"]));
    let slot = &room["slots"][0];
    assert_eq!(slot["name"], "full-check", "{room:#}");
    let [holder] = &slot["held_by"].as_array().unwrap()[..] else {
        panic!("one check holds the one place: {room:#}");
    };
    let named = room["factory_of"][holder.as_str().unwrap()]
        .as_str()
        .unwrap();
    assert!(
        named.starts_with("trial no-experiment.greet.current-"),
        "{named}"
    );
    let shown = succeeds(case.command(&["job", "room"])).stdout;
    let shown = String::from_utf8(shown).unwrap();
    assert!(
        shown.contains(&format!("{} ({named})", holder.as_str().unwrap())),
        "{shown}"
    );
    std::fs::write(&go, "").unwrap();

    lane.ends();
    let trials = trials.map(|trial| trial.answers()["trial"].clone());
    let saw = world.saw();
    assert_eq!(saw.len(), 6, "{saw:#?}");
    for check in saw.chunks(2) {
        let [began, ended] = [&check[0], &check[1]];
        assert_eq!(
            began.strip_prefix("began "),
            ended.strip_prefix("ended "),
            "two full checks ran at once: {saw:#?}"
        );
    }
    let of_trials = saw.iter().filter(|check| in_a_trial(check)).count();
    assert_eq!(of_trials, 4, "two trials and a lane: {saw:#?}");

    for trial in &trials {
        assert_eq!(trial["verdict"]["is"], "pass", "{trial:#}");
        for wait in logged(trial, "job.waits_for_room") {
            let why = wait["why"].as_str().unwrap();
            assert!(
                why.contains("another-factorys-job") && !why.contains("by wf-"),
                "a trial is told which other factory's job it waits for: {why}"
            );
        }
        let room: i64 = ["job.found_room", "job.left_without_room"]
            .iter()
            .flat_map(|over| logged(trial, over))
            .map(|over| over["waited_ms"].as_i64().unwrap())
            .sum();
        assert_eq!(
            room,
            waited(trial),
            "the record counts the wait the log tells of: {trial:#}"
        );
    }
    assert!(
        trials.iter().any(|trial| waited(trial) > 0),
        "the trial seen to wait for the other counts its wait: {trials:#?}"
    );
}
