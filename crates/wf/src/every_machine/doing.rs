use jiff::Timestamp;
use serde_json::Value;

use crate::factories_here::counted;
use crate::up::local_time;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LandsStacks {
    Runs,
    IsDown,
    No,
    NotSaid,
}

#[derive(Debug)]
pub(super) struct Doing {
    pub says: String,
    pub lands_stacks: LandsStacks,
}

impl LandsStacks {
    fn of(status: &Value) -> LandsStacks {
        match status.get("stack_lander") {
            None => LandsStacks::NotSaid,
            Some(Value::Null) => LandsStacks::No,
            Some(line) if line["running"] == true => LandsStacks::Runs,
            Some(_) => LandsStacks::IsDown,
        }
    }

    pub(super) fn has_one(self) -> bool {
        matches!(self, LandsStacks::Runs | LandsStacks::IsDown)
    }

    fn says(self) -> &'static str {
        match self {
            LandsStacks::Runs => "lands stacks",
            LandsStacks::IsDown => "is to land stacks, but its stack lander is down",
            LandsStacks::No => "lands no stacks",
            LandsStacks::NotSaid => "does not say whether it lands stacks",
        }
    }
}

fn stop_time(run: &Value, now: Timestamp) -> String {
    let until = match run.get("until") {
        None => return String::from("without saying until when"),
        Some(Value::Null) => String::from("with no stop time"),
        Some(until) => match until.as_str().and_then(|text| text.parse().ok()) {
            Some(at) if at <= now => format!("past its stop time {}", local_time(at)),
            Some(at) => format!("until {}", local_time(at)),
            None => format!("until {until}"),
        },
    };
    if run["until_empty"] == true {
        format!("{until} or until its work runs out")
    } else {
        until
    }
}

fn run(status: &Value, now: Timestamp) -> String {
    match status.get("run") {
        None => String::from("does not say whether a run is open"),
        Some(Value::Null) => String::from("no run is open"),
        Some(run) => {
            let id = run
                .get("id")
                .map_or_else(|| String::from("a run is"), |id| format!("run {id}"));
            format!("{id} open {}", stop_time(run, now))
        }
    }
}

fn lanes(status: &Value) -> String {
    let Some(lanes) = status["lanes"].as_array() else {
        return String::from("does not say what its lanes do");
    };
    let for_goals = status["goal_lanes"].as_array().into_iter().flatten();
    let all: Vec<&Value> = lanes.iter().chain(for_goals).collect();
    let at_work = all
        .iter()
        .filter(|line| line["running"] == true && !line["unit"].is_null())
        .count();
    format!("{at_work} of {} at work", counted(all.len(), "lane"))
}

fn landed(status: &Value) -> String {
    let when = if status["run"].is_object() {
        "in this run"
    } else {
        "since its last run began"
    };
    match status.get("landed") {
        Some(Value::Null) => String::from("no run has landed anything"),
        Some(landed) if landed["units"].is_array() => {
            let units = landed["units"].as_array().map_or(0, Vec::len);
            format!("{} landed {when}", counted(units, "unit"))
        }
        _ => String::from("does not say what landed"),
    }
}

fn not_read(status: &Value) -> Option<String> {
    let parts: Vec<&str> = status["not_read"]
        .as_array()?
        .iter()
        .filter_map(|not_read| not_read["part"].as_str())
        .collect();
    (!parts.is_empty()).then(|| format!("could not read {}", parts.join(", ")))
}

impl Doing {
    pub(super) fn of(status: &Value, now: Timestamp) -> Doing {
        let lands_stacks = LandsStacks::of(status);
        let mut parts = vec![
            run(status, now),
            lanes(status),
            landed(status),
            lands_stacks.says().to_owned(),
        ];
        parts.extend(not_read(status));
        Doing {
            says: parts.join(", "),
            lands_stacks,
        }
    }

    pub(super) fn with_no_state() -> Doing {
        Doing {
            says: String::from("no factory state there yet, so no run and nothing to report"),
            lands_stacks: LandsStacks::No,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Doing, LandsStacks};

    #[test]
    fn a_status_that_lacks_fields_still_has_a_line_that_says_which() {
        let now = "2030-01-02T03:04:05Z".parse().unwrap();
        let bare = Doing::of(&json!({}), now);
        assert_eq!(bare.lands_stacks, LandsStacks::NotSaid);
        assert_eq!(
            bare.says,
            "does not say whether a run is open, does not say what its lanes do, does not say what landed, does not say whether it lands stacks"
        );
        let older = json!({
            "run": {"id": 7},
            "lanes": [{"running": true, "unit": 3}, {"running": true, "unit": null}],
            "stack_lander": {"running": false},
            "not_read": [{"part": "github"}],
        });
        assert_eq!(
            Doing::of(&older, now).says,
            "run 7 open without saying until when, 1 of 2 lanes at work, does not say what landed, is to land stacks, but its stack lander is down, could not read github"
        );
    }

    #[test]
    fn a_run_past_its_stop_time_is_not_shown_as_running_until_then() {
        let now = "2030-01-02T03:04:05Z".parse().unwrap();
        let over = json!({"run": {"id": 7, "until": "2030-01-02T03:00:00Z"}});
        let says = Doing::of(&over, now).says;
        assert!(says.starts_with("run 7 open past its stop time "), "{says}");
    }
}
