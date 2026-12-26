#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;
use std::process::Command;

use support::{answers, git, succeeds, wfactory};
use wf::{Value, json};

const MONDAY: &str = "2026-01-05";
const FRIDAY: &str = "2026-01-09";
const NEXT_MONDAY: &str = "2026-01-12";

struct Checkout {
    dir: tempfile::TempDir,
    config: tempfile::TempDir,
    codex: tempfile::TempDir,
}

fn reply(id: &str, day: &str, model: &str, [input, cached, output]: [u64; 3]) -> Value {
    json!({
        "type": "assistant", "timestamp": format!("{day}T10:00:00Z"),
        "message": {
            "id": id, "model": model, "stop_reason": "end_turn",
            "content": [{"type": "text", "text": "a private answer"}],
            "usage": {
                "input_tokens": input, "cache_creation_input_tokens": 0,
                "cache_read_input_tokens": cached, "output_tokens": output,
            },
        },
    })
}

fn cut_off(mut reply: Value) -> Value {
    reply["message"]["stop_reason"] = Value::Null;
    reply
}

fn apps_total(of_each_model: &[[u64; 3]]) -> Value {
    let used: serde_json::Map<String, Value> = of_each_model
        .iter()
        .enumerate()
        .map(|(n, [input, cached, output])| {
            let used = json!({
                "inputTokens": input, "cacheCreationInputTokens": 0,
                "cacheReadInputTokens": cached, "outputTokens": output,
            });
            (format!("model-{n}"), used)
        })
        .collect();
    json!({"type": "cost-state", "modelUsage": used})
}

fn tokens([input, cached, output]: [u64; 3], at_least: bool) -> Value {
    json!({
        "input_tokens": input, "cached_input_tokens": cached,
        "output_tokens": output, "at_least": at_least,
    })
}

impl Checkout {
    fn new() -> Checkout {
        let checkout = Checkout {
            dir: tempfile::tempdir().unwrap(),
            config: tempfile::tempdir().unwrap(),
            codex: tempfile::tempdir().unwrap(),
        };
        git(&checkout.root(), &["init", "-q", "-b", "main"]);
        std::fs::create_dir_all(checkout.transcripts()).unwrap();
        checkout
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn transcripts(&self) -> PathBuf {
        self.config
            .path()
            .join(lane::PROJECTS_DIR)
            .join(lane::project_dir_name(&self.root()))
    }

    fn writes(&self, file: &str, lines: &[Value]) {
        let text: String = lines
            .iter()
            .enumerate()
            .map(|(n, line)| {
                let mut line = line.clone();
                line["uuid"] = json!(format!("line-{n}"));
                line["sessionId"] = json!("a-session");
                line["cwd"] = json!(self.root());
                line["gitBranch"] = json!("a-branch");
                format!("{line}\n")
            })
            .collect();
        let path = self.transcripts().join(file).with_extension("jsonl");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn writes_codex(&self, thread: &str, session: &str, totals: &[[u64; 3]], more: &[Value]) {
        let mut lines = vec![
            json!({"type": "session_meta", "payload": {
                "id": thread, "session_id": session, "cwd": self.root(), "source": "cli",
                "git": {"branch": "codex-branch"},
            }}),
            json!({"type": "turn_context", "payload": {"model": "codex-model"}}),
        ];
        lines.extend(totals.iter().map(|[input, cached, output]| {
            json!({"type": "event_msg", "payload": {"type": "token_count", "info": {
                "total_token_usage": {
                    "input_tokens": input, "cached_input_tokens": cached, "output_tokens": output,
                },
            }}})
        }));
        lines.extend(more.iter().cloned());
        let text: String = lines
            .into_iter()
            .map(|mut line| {
                line["timestamp"] = json!(format!("{MONDAY}T10:00:00Z"));
                format!("{line}\n")
            })
            .collect();
        let day = self.codex.path().join("sessions/2026/01/05");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join(format!("rollout-{thread}.jsonl")), text).unwrap();
    }

    fn cost(&self, args: &[&str]) -> Command {
        let mut command = wfactory(self.dir.path());
        command
            .arg("cost")
            .args(args)
            .current_dir(self.dir.path())
            .env("CODEX_HOME", self.codex.path())
            .env(lane::CONFIG_DIR_VAR, self.config.path());
        command
    }

    fn sessions(&self) -> Value {
        answers(self.cost(&["sessions", "--since", "36500d", "--json"]))
    }

    fn session(&self, session: &str) -> Value {
        let all = self.sessions();
        let listed = all["sessions"].as_array().unwrap();
        let found = listed.iter().find(|found| found["session"] == session);
        found.unwrap_or_else(|| panic!("{all:#}")).clone()
    }

    fn human(&self) -> String {
        let command = self.cost(&["sessions", "--since", "36500d"]);
        String::from_utf8(succeeds(command).stdout).unwrap()
    }
}

#[test]
fn a_reply_of_three_lines_counts_once_with_its_last_counts() {
    let checkout = Checkout::new();
    let line = |output| reply("r1", MONDAY, "a-model", [10, 100, output]);
    checkout.writes("opened", &[cut_off(line(1)), line(7), line(7)]);
    let session = checkout.session("opened");
    assert_eq!(session["total"], tokens([10, 100, 7], false));
    assert_eq!(session["branches"], json!(["a-branch"]));
    assert_eq!(session["apps_own_total"], Value::Null);
}

#[test]
fn a_session_with_two_subagents_shows_its_own_tokens_theirs_and_the_sum() {
    let checkout = Checkout::new();
    let summary = || answers(checkout.cost(&["summary", "--json"]));
    let units = || answers(checkout.cost(&["units", "--json"]));
    support::make_an_empty_state(&checkout.root().join(".wf"));
    drop(succeeds(checkout.cost(&["sessions"])));
    let of_lanes = (summary(), units());
    checkout.writes("opened", &[reply("r1", MONDAY, "a-model", [1_000, 5, 1])]);
    for (agent, used) in [("a", [200, 10, 2]), ("b", [30, 20, 4])] {
        checkout.writes(
            &format!("opened/subagents/agent-{agent}"),
            &[reply(agent, MONDAY, "a-small-model", used)],
        );
    }
    let session = checkout.session("opened");
    assert_eq!(session["own"], tokens([1_000, 5, 1], false));
    assert_eq!(session["subagents"], tokens([230, 30, 6], false));
    assert_eq!(session["total"], tokens([1_230, 35, 7], false));
    assert_eq!(session["models"], json!(["a-model", "a-small-model"]));
    let human = checkout.human();
    assert!(human.contains("1,000 + 230 = 1,230"), "{human}");
    assert_eq!((summary(), units()), of_lanes);
}

#[test]
fn a_reply_cut_off_before_its_last_count_or_a_broken_line_makes_the_figure_at_least() {
    let checkout = Checkout::new();
    checkout.writes(
        "cut-off",
        &[
            reply("r1", MONDAY, "a-model", [10, 0, 5]),
            cut_off(reply("r2", MONDAY, "a-model", [10, 0, 1])),
        ],
    );
    checkout.writes("broken", &[reply("r3", MONDAY, "a-model", [3, 0, 4])]);
    let broken = checkout.transcripts().join("broken.jsonl");
    let whole = std::fs::read_to_string(&broken).unwrap();
    std::fs::write(&broken, format!("{whole}{{\"type\": \"assis")).unwrap();
    assert_eq!(
        checkout.session("cut-off")["total"],
        tokens([20, 0, 6], true)
    );
    assert_eq!(checkout.session("broken")["total"], tokens([3, 0, 4], true));
    let human = checkout.human();
    assert!(human.contains("at least 20"), "{human}");
    assert!(human.contains("at least 23"), "{human}");
}

#[test]
fn a_model_nobody_has_seen_is_shown_as_it_is_written() {
    let checkout = Checkout::new();
    let model = "Some-Vendor/unheard.of:9[2m]";
    checkout.writes("opened", &[reply("r1", MONDAY, model, [1, 1, 1])]);
    assert_eq!(checkout.session("opened")["models"], json!([model]));
    assert!(checkout.human().contains(model));
}

#[test]
fn a_session_that_took_a_unit_is_marked_from_the_moment_it_took_it() {
    let checkout = Checkout::new();
    let state = checkout.root().join(".wf");
    support::make_an_empty_state(&state);
    let (layer, guard) = logdb::open(&wf::log_path(&state), String::from("fixture"), |error| {
        panic!("{error}")
    })
    .unwrap();
    test_log::captured_by(layer, || {
        tracing::info!(
            name: "unit.taken_by_hand",
            id = 3, attempt = 1, holder = format!("{}took", lane::CLAUDE_HOLDER_PREFIX),
            "unit.taken_by_hand"
        );
        tracing::info!(
            name: "session.ended",
            unit = 4, attempt = 1, effect = 1, session = "took",
            "session.ended"
        );
    });
    drop(guard);
    checkout.writes("took", &[reply("r1", MONDAY, "a-model", [10, 0, 1])]);
    checkout.writes("only-talked", &[reply("r2", MONDAY, "a-model", [5, 0, 1])]);
    assert_eq!(checkout.session("took")["units_taken"], json!([3, 4]));
    assert_eq!(checkout.session("only-talked")["units_taken"], json!([]));
    let week = &checkout.sessions()["weeks"][0];
    assert_eq!(week["sessions"], 2);
    assert_eq!(week["total"], tokens([15, 0, 2], false));
    assert_eq!(week["sessions_that_took_a_unit"], 1);
    assert_eq!(
        week["used_by_sessions_that_took_a_unit"]["total"],
        tokens([10, 0, 1], false)
    );
    let human = checkout.human();
    assert!(human.contains("unit 3, unit 4"), "{human}");
}

#[test]
fn a_reply_counts_in_the_week_it_was_made() {
    let checkout = Checkout::new();
    checkout.writes(
        "opened",
        &[
            reply("r1", MONDAY, "a-model", [1, 0, 1]),
            reply("r2", FRIDAY, "a-model", [2, 0, 1]),
            reply("r3", NEXT_MONDAY, "a-model", [4, 0, 1]),
        ],
    );
    let all = checkout.sessions();
    let weeks: Vec<(&str, u64)> = all["weeks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|week| {
            let total = week["total"]["input_tokens"].as_u64().unwrap();
            (week["from"].as_str().unwrap(), total)
        })
        .collect();
    assert_eq!(weeks, [(NEXT_MONDAY, 4), (MONDAY, 3)]);
}

#[test]
fn a_reply_copied_into_a_fork_counts_only_for_the_session_that_made_it() {
    let checkout = Checkout::new();
    let made = reply("r1", MONDAY, "a-model", [10, 0, 1]);
    let mut copied = made.clone();
    copied["forkedFrom"] = json!({"sessionId": "z-parent", "messageUuid": "line-0"});
    checkout.writes("z-parent", std::slice::from_ref(&made));
    checkout.writes(
        "a-fork",
        &[copied, reply("r2", FRIDAY, "a-model", [5, 0, 1])],
    );
    checkout.writes(
        "goes-on-in-a-new-file",
        &[made, reply("r3", FRIDAY, "a-model", [3, 0, 1])],
    );
    assert_eq!(
        checkout.session("a-fork")["total"],
        tokens([5, 0, 1], false)
    );
    assert_eq!(
        checkout.session("z-parent")["total"],
        tokens([10, 0, 1], false)
    );
    assert_eq!(
        checkout.session("goes-on-in-a-new-file")["total"],
        tokens([3, 0, 1], false)
    );
    let all = checkout.sessions();
    assert_eq!(all["weeks"][0]["total"], tokens([18, 0, 3], false));
    assert_eq!(all["sessions_with_only_replies_of_others"], 0);
}

#[test]
fn a_copy_that_goes_on_at_the_same_moment_does_not_take_the_replies_of_its_maker() {
    let checkout = Checkout::new();
    let made = reply("r1", MONDAY, "a-model", [10, 0, 1]);
    checkout.writes("z-parent", std::slice::from_ref(&made));
    checkout.writes("a-copy", &[made, reply("r2", MONDAY, "a-model", [3, 0, 1])]);
    assert_eq!(
        checkout.session("z-parent")["total"],
        tokens([10, 0, 1], false)
    );
    assert_eq!(
        checkout.session("a-copy")["total"],
        tokens([3, 0, 1], false)
    );
}

#[test]
fn a_session_whose_replies_all_count_for_another_is_said_to_be_left_out() {
    let checkout = Checkout::new();
    let made = reply("r1", MONDAY, "a-model", [10, 0, 1]);
    checkout.writes("one", std::slice::from_ref(&made));
    checkout.writes("the-same", &[made]);
    let all = checkout.sessions();
    assert_eq!(all["sessions"].as_array().unwrap().len(), 1, "{all:#}");
    assert_eq!(all["weeks"][0]["total"], tokens([10, 0, 1], false));
    assert_eq!(all["sessions_with_only_replies_of_others"], 1);
    let human = checkout.human();
    assert!(human.contains("sessions left out: 1, every"), "{human}");
}

#[test]
fn only_a_forgotten_session_someone_opened_counts_as_left_out_on_request() {
    let checkout = Checkout::new();
    let state = checkout.root().join(".wf");
    support::make_an_empty_state(&state);
    let (layer, guard) = logdb::open(&wf::log_path(&state), String::from("fixture"), |error| {
        panic!("{error}")
    })
    .unwrap();
    test_log::captured_by(layer, || {
        tracing::info!(
            name: "session.ended",
            unit = 3, attempt = 1, effect = 1, job = 70, session = "of-a-lane",
            "session.ended"
        );
    });
    drop(guard);
    for session in ["of-a-lane", "opened"] {
        checkout.writes(session, &[reply(session, MONDAY, "a-model", [1, 0, 1])]);
    }
    assert_eq!(checkout.sessions()["sessions"].as_array().unwrap().len(), 1);
    lane::Forgetting::begin(&state)
        .unwrap()
        .forget(["of-a-lane", "opened"], jiff::Timestamp::UNIX_EPOCH)
        .unwrap();
    let all = checkout.sessions();
    assert_eq!(all["sessions"], json!([]));
    assert_eq!(all["left_out_on_request"], 1);
    let mut listed = wfactory(&checkout.root());
    listed
        .args(["facts", "list", "--since", "36500d", "--json"])
        .current_dir(checkout.root())
        .env("CODEX_HOME", checkout.codex.path())
        .env(lane::CONFIG_DIR_VAR, checkout.config.path());
    assert_eq!(answers(listed)["left_out_on_request"], 2);
}

#[test]
fn the_total_the_app_wrote_is_compared_with_the_sum() {
    let checkout = Checkout::new();
    let made = |id| reply(id, MONDAY, "a-model", [10, 100, 5]);
    checkout.writes("equal", &[made("r1"), apps_total(&[[10, 100, 5]])]);
    checkout.writes(
        "differs",
        &[made("r2"), apps_total(&[[10, 100, 5], [1_500, 0, 2]])],
    );
    checkout.writes(
        "goes-on",
        &[made("r3"), apps_total(&[[10, 100, 5]]), made("r4")],
    );
    let compared = checkout.session("differs");
    assert_eq!(
        compared["apps_own_total"],
        json!({
            "input_tokens": 1_510, "cached_input_tokens": 100, "output_tokens": 7,
            "is_older_than_the_last_reply": false,
        })
    );
    let human = checkout.human();
    let line = |session: &str| {
        let found = human.lines().find(|line| line.starts_with(session));
        found.unwrap_or_else(|| panic!("{human}"))
    };
    assert!(line("equal").contains("the same"), "{human}");
    assert!(
        line("differs").contains("1,500 more in, 2 more out"),
        "{human}"
    );
    assert!(
        line("goes-on").contains("older than the last reply"),
        "{human}"
    );
}

#[test]
fn a_codex_session_is_shown_with_its_subagents_and_those_they_started() {
    let checkout = Checkout::new();
    checkout.writes_codex("opened", "opened", &[[10, 4, 1], [30, 14, 3]], &[]);
    checkout.writes_codex("helper", "opened", &[[7, 0, 2]], &[]);
    checkout.writes_codex("helpers-helper", "helper", &[[5, 0, 1]], &[]);
    let stopped = json!({"type": "event_msg", "payload": {"type": "turn_aborted"}});
    checkout.writes_codex("stopped", "stopped", &[[2, 0, 1]], &[stopped]);
    let session = checkout.session("opened");
    assert_eq!(session["app"], "codex");
    assert_eq!(session["own"], tokens([16, 14, 3], false));
    assert_eq!(session["subagents"], tokens([12, 0, 3], false));
    assert_eq!(session["branches"], json!(["codex-branch"]));
    assert_eq!(session["models"], json!(["codex-model"]));
    assert_eq!(
        checkout.session("stopped")["total"],
        tokens([2, 0, 1], true)
    );
}
