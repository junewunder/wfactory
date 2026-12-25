use serde::Serialize;
use serde_json::Value;

use crate::factories_here::{counted, on_one_line};

pub(super) struct Who<'a> {
    pub factory: &'a str,
    pub machine: &'a str,
    pub ssh: Option<&'a str>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(super) struct Need {
    machine: String,
    what: String,
    command: String,
}

impl Need {
    pub(super) fn lines(&self) -> String {
        format!("  {}: {}\n    {}\n", self.machine, self.what, self.command)
    }
}

impl Who<'_> {
    pub(super) fn command(&self, words: &[&str]) -> String {
        let words: Vec<String> = [self.factory, "--machine", self.machine]
            .iter()
            .chain(words)
            .map(|word| (*word).to_owned())
            .collect();
        lane::shell_join(&words)
    }

    fn need(&self, what: String, command: String) -> Need {
        Need {
            machine: self.machine.to_owned(),
            what,
            command,
        }
    }

    fn see_status(&self, what: String) -> Need {
        self.need(what, self.command(&["status"]))
    }
}

fn is_nothing(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

fn word(item: &Value, field: &str) -> Option<String> {
    match item.get(field)? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn because(item: &Value, field: &str) -> String {
    word(item, field)
        .map(|why| on_one_line(&why))
        .filter(|why| !why.is_empty())
        .map(|why| format!(": {why}"))
        .unwrap_or_default()
}

fn titled(item: &Value) -> String {
    word(item, "title")
        .map(|title| format!(" {title:?}"))
        .unwrap_or_default()
}

fn question(who: &Who<'_>, item: &Value) -> Option<Need> {
    let id = word(item, "question")?;
    let answer = who.command(&["tracker", "answer", &id]);
    let title = titled(item);
    Some(match item["options"].as_array() {
        Some(options) if options.is_empty() => who.need(
            format!("question {id}{title} is open"),
            format!("{answer} --note ANSWER"),
        ),
        Some(options) => {
            let keys: Vec<&str> = options.iter().filter_map(Value::as_str).collect();
            who.need(
                format!(
                    "question {id}{title} is open, and KEY is one of {}",
                    keys.join(", ")
                ),
                format!("{answer} KEY --note WHY"),
            )
        }
        None => who.need(
            format!(
                "question {id}{title} is open, and {} says whether it takes a KEY",
                who.command(&["tracker", "question", "show", &id])
            ),
            format!("{answer} [KEY] --note WHY"),
        ),
    })
}

fn stuck(who: &Who<'_>, item: &Value) -> Option<Need> {
    let id = word(item, "unit")?;
    Some(who.need(
        format!("unit {id}{} is stuck{}", titled(item), because(item, "why")),
        format!("{} --note WHY", who.command(&["tracker", "requeue", &id])),
    ))
}

fn planned_command(who: &Who<'_>, item: &Value) -> Option<Need> {
    let id = word(item, "id")?;
    let words: Vec<String> = item["words"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|word| word.as_str().map(str::to_owned))
        .collect();
    let state = word(item, "state").unwrap_or_else(|| String::from("not done"));
    Some(who.need(
        format!(
            "planned command {id} ({}) is {state}{}. Plan it again with at, or dismiss it",
            lane::shell_join(&words),
            because(item, "ended_because")
        ),
        format!("{} --note WHY", who.command(&["at", "dismiss", &id])),
    ))
}

fn no_lander(who: &Who<'_>, item: &Value) -> Option<Need> {
    let units = counted(item["units"].as_array()?.len(), "unit");
    let scope = word(item, "scope")
        .map(|scope| format!(" in scope {scope}"))
        .unwrap_or_default();
    let what = format!(
        "{units} to land{scope}, and no lander runs{}",
        because(item, "left_down")
    );
    let up: &[&str] = if item["left_down"].is_null() {
        &["up", "--lanes", "1"]
    } else {
        &["up", "--keep-settings"]
    };
    Some(who.need(what, who.command(up)))
}

fn github_sign_in(who: &Who<'_>, item: &Value) -> Option<Need> {
    let command = word(item, "command")?;
    let command = match who.ssh {
        None => command,
        Some(host) => format!("ssh -t {} {command}", lane::shell_join(&[host.to_owned()])),
    };
    let host = word(item, "host").unwrap_or_else(|| String::from("GitHub"));
    Some(who.need(
        format!("gh has no sign-in for {host} that works for the lanes"),
        command,
    ))
}

fn stranded_run(who: &Who<'_>, item: &Value) -> Option<Need> {
    let run = word(item, "run")?;
    Some(who.need(
        format!("run {run} is stranded on a wf build that cannot open its state"),
        who.command(&["up", "--keep-settings"]),
    ))
}

type Reads = fn(&Who<'_>, &Value) -> Option<Need>;

fn reads(kind: &str) -> Option<Reads> {
    Some(match kind {
        "questions" => question,
        "stuck" => stuck,
        "planned_commands" => planned_command,
        "no_lander" => no_lander,
        "github_sign_in" => github_sign_in,
        "stranded_run" => stranded_run,
        "low_disk" => |who, _| {
            Some(who.need(
                String::from(
                    "the disk that holds its state is nearly full: free some space, and this says what the factory keeps",
                ),
                who.command(&["status", "--disk"]),
            ))
        },
        _ => return None,
    })
}

fn of_kind(who: &Who<'_>, kind: &str, value: &Value) -> Vec<Need> {
    let items = value
        .as_array()
        .map_or(std::slice::from_ref(value), Vec::as_slice);
    items
        .iter()
        .map(|item| {
            reads(kind)
                .and_then(|read| read(who, item))
                .unwrap_or_else(|| {
                    who.see_status(format!(
                        "{} waits on you, in a form this wf cannot read",
                        kind.replace('_', " ")
                    ))
                })
        })
        .collect()
}

pub(super) fn of(status: &Value, who: &Who<'_>) -> Vec<Need> {
    let Some(waits) = status.get("needs_the_owner").and_then(Value::as_object) else {
        return vec![who.see_status(String::from("it does not say what waits on you"))];
    };
    waits
        .iter()
        .filter(|(_, value)| !is_nothing(value))
        .flat_map(|(kind, value)| of_kind(who, kind, value))
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Who, of};

    fn commands(waits: Value) -> Vec<String> {
        let who = Who {
            factory: "toy",
            machine: "den",
            ssh: Some("me@den.example"),
        };
        of(&json!({ "needs_the_owner": waits }), &who)
            .into_iter()
            .map(|need| need.command)
            .collect()
    }

    #[test]
    fn each_thing_that_waits_has_the_whole_command_that_answers_it_on_its_machine() {
        let every = json!({
            "stranded_run": {"run": 4},
            "low_disk": true,
            "github_sign_in": {"host": "github.com", "command": "gh auth login --hostname github.com"},
            "no_lander": [
                {"scope": null, "units": [1], "left_down": null},
                {"scope": "docs", "units": [2, 3], "left_down": "it died"},
            ],
            "questions": [
                {"question": "q:which", "title": "Which?", "options": ["a", "b"]},
                {"question": "q:7", "title": "What?", "options": []},
                {"question": "q:old", "title": "From an older wf?"},
            ],
            "stuck": [{"unit": 12, "title": "t", "why": "it\nbroke"}],
            "planned_commands": [{"id": 3, "words": ["up"], "state": "failed"}],
        });
        assert_eq!(
            commands(every),
            [
                "toy --machine den up --keep-settings",
                "toy --machine den status --disk",
                "ssh -t me@den.example gh auth login --hostname github.com",
                "toy --machine den up --lanes 1",
                "toy --machine den up --keep-settings",
                "toy --machine den tracker answer q:which KEY --note WHY",
                "toy --machine den tracker answer q:7 --note ANSWER",
                "toy --machine den tracker answer q:old [KEY] --note WHY",
                "toy --machine den tracker requeue 12 --note WHY",
                "toy --machine den at dismiss 3 --note WHY",
            ]
        );
    }

    #[test]
    fn what_waits_in_a_form_not_known_here_is_still_said() {
        let see = ["toy --machine den status"];
        assert_eq!(commands(json!({"from_the_future": [{"x": 1}]})), see);
        assert_eq!(commands(json!({"stuck": [{"title": "no id"}]})), see);
        assert_eq!(commands(Value::Null), see);
        let nothing = json!({"stuck": [], "low_disk": false, "stranded_run": null});
        assert!(commands(nothing).is_empty());
    }
}
