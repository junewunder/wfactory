#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde_json::Value;
use support::github::GitHub;
use support::{answers, has_a_running_lane, logged};

const STAND_IN_TAKES: Duration = Duration::from_secs(90);
const IN_TIME: Duration = Duration::from_secs(20);
const LAST_LISTED: &str = "status-listings.json";

#[expect(
    clippy::disallowed_methods,
    reason = "a run is told apart from one of long ago by the real clock"
)]
fn now() -> jiff::Timestamp {
    jiff::Timestamp::now()
}

fn answers_in_time(command: Command) -> Value {
    let began = os::call_began();
    let shown = answers(command);
    let took = began.elapsed();
    assert!(
        took < IN_TIME,
        "status waited {took:?} for a stand-in that takes {STAND_IN_TAKES:?}: {shown:#}"
    );
    shown
}

fn is_slow(github: &GitHub, program: &str) {
    github.world.installs(
        program,
        &format!(
            "echo asked >> '{}'\nexec sleep {}",
            asked(github, program).display(),
            STAND_IN_TAKES.as_secs()
        ),
    );
}

fn asked(github: &GitHub, program: &str) -> std::path::PathBuf {
    github.world.at(&format!("asked-{program}"))
}

fn status(github: &GitHub) -> Command {
    github.runs(&["--json", "status"])
}

fn with_nothing_kept_from_github(github: &GitHub) -> Command {
    let mut command = status(github);
    command.env("WF_GITHUB_FILE", github.world.at("other-github.json"));
    command
}

fn parts_not_read(shown: &Value) -> Vec<&str> {
    shown["not_read"]
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .map(|not_read| not_read["part"].as_str().unwrap())
                .collect()
        })
        .unwrap_or_default()
}

fn shows_the_last_listing(shown: &Value, first: &Value) {
    let not_read = &shown["not_read"][0];
    assert!(
        not_read["shown_from"].is_string() && not_read["age_seconds"].as_i64().unwrap() >= 0,
        "{not_read:#}"
    );
    assert!(
        not_read["why"]
            .as_str()
            .unwrap()
            .contains("no answer within"),
        "{not_read:#}"
    );
    assert_eq!(shown["queue"]["new"], first["queue"]["new"]);
}

fn with_an_answer_from_before() -> (GitHub, Value) {
    let github = GitHub::with_a_ready_issue();
    let first = answers(status(&github));
    assert_eq!(parts_not_read(&first), [""; 0], "{first:#}");
    assert_eq!(first["queue"]["new"][0]["title"], "Say hello", "{first:#}");
    (github, first)
}

fn has_a_standing_fault(state: &Path) {
    let since = now() - jiff::SignedDuration::from_mins(30);
    let cannot_run = serde_json::json!({
        "unsure": false,
        "cannot_run": {
            "since": since,
            "until": now(),
            "in_a_row": 2,
            "why": "killed for memory",
        },
    });
    std::fs::write(state.join(lane::STACK_CHECK_FILE), cannot_run.to_string()).unwrap();
}

fn names_the_standing_fault(shown: &Value) {
    let faults: Vec<&Value> = shown["faults"]
        .as_array()
        .unwrap()
        .iter()
        .map(|fault| &fault["key"])
        .collect();
    assert_eq!(faults, ["stack_check"], "{shown:#}");
}

#[test]
fn with_a_slow_github_status_names_the_faults_and_shows_the_last_listing_and_its_age() {
    let (github, first) = with_an_answer_from_before();
    has_a_standing_fault(&github.world.at("state"));
    is_slow(&github, "gh");
    let shown = answers_in_time(with_nothing_kept_from_github(&github));
    assert!(asked(&github, "gh").exists());
    names_the_standing_fault(&shown);
    assert_eq!(parts_not_read(&shown), ["github"], "{shown:#}");
    shows_the_last_listing(&shown, &first);
    let told = logged(&github.world.at("state"), "status.not_read");
    assert_eq!(told.len(), 1, "{told:#?}");
    assert_eq!(told[0]["part"], "Github", "{told:#?}");

    std::fs::remove_file(github.world.at("state").join(LAST_LISTED)).unwrap();
    let shown = answers_in_time(with_nothing_kept_from_github(&github));
    assert_eq!(parts_not_read(&shown), ["github"], "{shown:#}");
    names_the_standing_fault(&shown);
    assert!(shown["not_read"][0]["shown_from"].is_null(), "{shown:#}");
    assert_eq!(
        shown["not_read"][0]["instead"], "its issues are left out, as no earlier listing is kept",
        "{shown:#}"
    );
}

#[test]
fn with_a_slow_git_status_finds_the_state_and_shows_the_last_listing() {
    status_with_a_slow_git(false);
}

#[test]
fn with_a_slow_git_status_in_a_submodule_shows_the_superprojects_last_listing() {
    status_with_a_slow_git(true);
}

fn status_with_a_slow_git(in_submodule: bool) {
    let github = GitHub::with_a_ready_issue();
    let repo = github.world.repo();
    let from = if in_submodule {
        std::fs::create_dir_all(repo.join("crates/harness")).unwrap();
        std::fs::write(repo.join("crates/harness/Cargo.toml"), "").unwrap();
        support::git(
            &repo,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                github.world.at("origin.git").to_str().unwrap(),
                "inner",
            ],
        );
        repo.join("inner")
    } else {
        repo
    };
    let in_the_checkout = |mut command: Command| {
        command.env("WF_STATE_DIR", github.world.repo().join(".wf"));
        command
    };
    support::make_an_empty_state(&github.world.repo().join(".wf"));
    let first = answers(in_the_checkout(status(&github)));
    is_slow(&github, "git");
    let mut late = status(&github);
    late.env_remove("WF_STATE_DIR").current_dir(&from);
    let shown = answers_in_time(late);
    if in_submodule {
        assert!(!from.join(".wf").exists());
    }
    assert!(asked(&github, "git").exists());
    assert_eq!(parts_not_read(&shown), ["git"], "{shown:#}");
    shows_the_last_listing(&shown, &first);
}

#[test]
fn with_a_slow_service_manager_status_shows_lanes_as_last_recorded() {
    let (github, _) = with_an_answer_from_before();
    has_a_running_lane(&github.world.at("state"), now());
    is_slow(&github, "systemctl");
    let shown = answers_in_time(status(&github));
    assert!(asked(&github, "systemctl").exists());
    assert_eq!(parts_not_read(&shown), ["service_manager"], "{shown:#}");
    assert_eq!(shown["lanes"][0]["running"], true, "{shown:#}");
    assert_eq!(
        shown["not_read"][0]["instead"], "jobs are shown as last recorded",
        "{shown:#}"
    );
    assert!(shown["faults_not_judged"].is_null(), "{shown:#}");
}

#[test]
fn with_every_outside_command_slow_status_answers_and_never_waits_for_disk_usage() {
    let (github, first) = with_an_answer_from_before();
    has_a_running_lane(&github.world.at("state"), now());
    for program in ["git", "gh", "systemctl", "du", "df"] {
        is_slow(&github, program);
    }
    let shown = answers_in_time(with_nothing_kept_from_github(&github));
    assert_eq!(
        parts_not_read(&shown),
        ["git", "service_manager"],
        "{shown:#}"
    );
    shows_the_last_listing(&shown, &first);
    assert_eq!(
        shown["faults_not_judged"],
        serde_json::json!(["queue_short"]),
        "{shown:#}"
    );
    assert_eq!(shown["disk_usage"]["reading"], "not_measured", "{shown:#}");
    for unused in ["du", "df"] {
        assert!(!asked(&github, unused).exists(), "status ran {unused}");
    }
}

#[test]
fn the_next_status_only_confirms_the_listing_and_the_log_says_what_each_part_took() {
    let github = GitHub::with_a_ready_issue();
    let world = &github.world;
    let usual = world.at("bin/gh-usual");
    std::fs::rename(world.at("bin/gh"), &usual).unwrap();
    world.installs("gh", &format!(r#"
case "$*" in
    "api repos/o/r/issues?"*)
        echo "gh $*" >> '{}'
        case "$*" in
            *'If-None-Match: "first"'*) printf 'HTTP/2.0 304 Not Modified\r\n\r\n'; echo 'gh: HTTP 304' >&2; exit 1 ;;
            *) printf 'HTTP/2.0 200 OK\r\nETag: "first"\r\n\r\n[{{"updated_at":"2026-01-01T00:00:00Z"}}]\n' ;;
        esac ;;
    *) exec '{}' "$@" ;;
esac"#, world.at("calls").display(), usual.display()));
    let first = answers(status(&github));
    assert_eq!(first["queue"]["new"][0]["title"], "Say hello", "{first:#}");
    let asked = world.gh_calls().len();
    let again = answers(status(&github));
    assert_eq!(again["queue"]["new"], first["queue"]["new"]);
    assert_eq!(
        &world.gh_calls()[asked..],
        [
            "api repos/o/r/issues?state=all&sort=updated&direction=desc&per_page=1 --include -H If-None-Match: \"first\""
        ]
    );
    assert!(again["queue"]["listed"][0]["age_seconds"].is_number());

    let log = wf::log_path(&github.world.at("state"));
    let log = rusqlite::Connection::open(log).unwrap();
    let timed: Vec<String> = log
        .prepare(
            "SELECT DISTINCT json_extract(fields, '$.part') FROM span
             WHERE name = 'status.part' AND closed_at IS NOT NULL",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for part in [
        "git",
        "github",
        "held_in_the_log",
        "disk",
        "may_sleep",
        "wait_for_git_and_github",
        "show",
        "close_the_store",
    ] {
        assert!(
            timed.iter().any(|name| name == part),
            "{part} is not in {timed:?}"
        );
    }
}

#[test]
fn a_lane_whose_gh_is_signed_out_is_explained_by_status_until_one_look_succeeds() {
    let github = GitHub::with_a_ready_issue();
    has_a_running_lane(&github.world.at("state"), now());
    let gh = github.world.at("bin/gh");
    let signed_in = std::fs::read_to_string(&gh).unwrap();
    github.world.installs(
        "gh",
        "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2\nexit 4",
    );
    let looks = || support::succeeds(github.runs(&["lane", "--name", "t", "--once"]));
    looks();
    let shown = answers(status(&github));
    let failed = &shown["failed_looks"][0];
    assert_eq!(failed["lanes"], serde_json::json!(["lane-1"]), "{shown:#}");
    assert!(failed["since"].is_string(), "{shown:#}");
    let why = failed["why"].as_str().unwrap();
    assert!(why.contains("gh auth login"), "{shown:#}");
    let idle = shown["lanes"][0]["idle"].as_str().unwrap();
    assert!(idle.contains("gh auth login"), "{idle}");
    assert!(!idle.contains("at its next look"), "{idle}");
    let command = &shown["needs_the_owner"]["github_sign_in"]["command"];
    assert_eq!(command, "gh auth login --hostname github.com", "{shown:#}");

    os::write_program(&gh, signed_in).unwrap();
    looks();
    let shown = answers(status(&github));
    assert!(shown["failed_looks"].is_null(), "{shown:#}");
    assert!(
        shown["needs_the_owner"]["github_sign_in"].is_null(),
        "{shown:#}"
    );
}

#[test]
fn with_a_service_manager_that_never_answers_status_names_it_from_the_calls_counted_before() {
    let (github, first) = with_an_answer_from_before();
    has_a_running_lane(&github.world.at("state"), now());
    is_slow(&github, "systemctl");
    let no_answer_within = Duration::from_millis(100);
    let lane = os::Systemd::new()
        .with_systemctl(github.world.at("bin/systemctl"))
        .with_limit(no_answer_within)
        .counting_calls_unanswered_within(no_answer_within)
        .admitting_apart_in(github.world.at(""));
    for _ in 0..os::UNANSWERED_CALLS_THAT_SHOW_A_SLOW_MANAGER {
        assert!(os::Os::names(&lane, "wf-").is_err());
    }
    let shown = answers_in_time(status(&github));
    let faults = shown["faults"].as_array().unwrap();
    let slow = faults
        .iter()
        .find(|fault| fault["key"] == "service_manager_slow")
        .unwrap_or_else(|| panic!("{shown:#}"));
    let reason = slow["reason"].as_str().unwrap();
    assert!(
        reason.contains("systemctl --user reset-failed 'wf-*'"),
        "{reason}"
    );
    assert_eq!(parts_not_read(&shown), ["service_manager"], "{shown:#}");
    assert_eq!(shown["lanes"][0]["running"], true, "{shown:#}");
    assert_eq!(shown["queue"]["new"], first["queue"]["new"]);
}
