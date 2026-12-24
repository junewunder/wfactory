use std::io::Read;

use experiments::Trials;
use wf::anyhow::{Context, Result};
use wf::clap::{self, Args, Subcommand};
use wf::{Hand, json};

const EXAMPLE: &str = r#"{
  "experiment": "E-001",
  "case": "login-timeout",
  "case_fingerprint": "made-up-case-fingerprint",
  "arm": {"name": "current", "fingerprint": "made-up-arm-fingerprint"},
  "repeat": 1,
  "worker": {"name": "claude", "model": "made-up-model", "settings": {"effort": "high"}},
  "factory_build": "made-up-build",
  "sessions": ["made-up-session"],
  "started": "2026-01-01T10:00:00Z",
  "ended": "2026-01-01T10:30:00Z",
  "waited_for_room_ms": 240000,
  "ending": {"how": "cant", "why": "made-up reason"},
  "verdict": {"is": "no_verdict", "reason": "the sealed check could not start"},
  "usage": {"input_tokens": 1200, "cached_input_tokens": 800, "output_tokens": 90},
  "evidence": "/made-up/evidence",
  "facts": {"reviews": 2}
}"#;

#[derive(Subcommand)]
#[command(about = "Keep a record of each run of one arm on one case, in the state directory")]
pub enum Trial {
    Add(Add),
}

#[derive(Args)]
#[command(
    about = "Append one trial record, read as JSON from standard input",
    after_help = format!("A record looks like this:\n\n{EXAMPLE}\n\nLeave out experiment for a trial outside any experiment, and case_fingerprint, model, settings, why and facts when there are none. Give the worker scripted = true when a script stood in for the model. Without it the trial counts as one with a model worker, which trial run --help tells of. Leave out usage, a count in it, or waited_for_room_ms, that was not reported: 0 says that 0 was reported. That time, in which a job of the trial waited for a place or memory on this machine, is no part of what the trial worked. A verdict is pass, fail or no_verdict, and only no_verdict takes a reason, which it needs.")
)]
pub struct Add {}

impl Trial {
    pub fn run(self, hand: &Hand<'_>) -> Result<()> {
        match self {
            Trial::Add(Add {}) => add(hand),
        }
    }
}

fn add(hand: &Hand<'_>) -> Result<()> {
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .context("cannot read the trial record from standard input")?;
    let trial = parsed(&text)?;
    let path = Trials::of_state_dir(hand.state_dir()).append(&trial, &super::records(hand)?)?;
    hand.show(
        &format!(
            "{} under arm {}, repeat {}: {}\nwrote {}",
            trial.case,
            trial.arm.name,
            trial.repeat,
            trial.verdict,
            path.display()
        ),
        &json!({ "path": path, "trial": trial }),
    )
}

fn parsed(text: &str) -> Result<experiments::Trial> {
    const MISFIT: &str =
        "standard input is not one trial record: experiment trial add --help shows one";
    let mut json = serde_json::Deserializer::from_str(text);
    let trial = serde_path_to_error::deserialize(&mut json).context(MISFIT)?;
    json.end().context(MISFIT)?;
    Ok(trial)
}

#[cfg(test)]
mod tests {
    use super::{EXAMPLE, parsed};

    #[test]
    fn the_record_in_the_help_is_one_and_shows_every_key() {
        let trial = parsed(EXAMPLE).unwrap_or_else(|error| panic!("{error:#}"));
        let shown: wf::Value =
            serde_json::from_str(EXAMPLE).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(wf::json!(trial), shown);
    }

    #[test]
    fn a_misfit_is_refused_naming_where_it_is_and_the_help() {
        for (text, says) in [
            (
                EXAMPLE.replace("\"high\"}", "\"high\"}, \"modle\": 1"),
                "worker.modle",
            ),
            (
                EXAMPLE.replace("\"no_verdict\"", "\"pass\""),
                "takes no reason",
            ),
            (format!("{EXAMPLE}{EXAMPLE}"), "trailing characters"),
            (String::new(), "EOF"),
        ] {
            let refused =
                parsed(&text).map_or_else(|error| format!("{error:#}"), |_| String::new());
            for part in [says, "experiment trial add --help"] {
                assert!(refused.contains(part), "{part}: {refused}");
            }
        }
    }
}
