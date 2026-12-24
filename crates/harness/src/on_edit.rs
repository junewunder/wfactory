use std::path::{Path, PathBuf};

use serde::Deserialize;
use wf::anyhow::{self, Context};
use wf::{Factory, Hand, UnitId, Value, clap, json};

use crate::guide::Guide;
use crate::{offered, second_arm};

pub const TOOLS: [&str; 2] = ["Edit", "Write"];
pub const COMMAND: &str = "guide-on-edit";
pub const DELIVERED: &str = "guide.delivered";

pub fn register(factory: Factory) -> Factory {
    factory.command(
        clap::Command::new(COMMAND)
            .about("Answer Claude Code's PostToolUse hook in a lane's session: print the guide its arm gives at the first edit under the guide's paths")
            .hide(true),
        |_, hand| match hook_input(std::io::stdin()) {
            Some(HookInput::PostToolUse(edited)) => deliver(hand, &edited),
            None => Ok(()),
        },
    )
}

pub fn hook() -> String {
    format!(r#"eval "set -- $WF_SUBMIT"; exec "$1" {COMMAND} --quiet"#)
}

fn hook_input(input: impl std::io::Read) -> Option<HookInput> {
    serde_json::from_reader(input).ok()
}

#[derive(Deserialize)]
#[serde(tag = "hook_event_name")]
enum HookInput {
    PostToolUse(Edited),
}

#[derive(Deserialize)]
struct Edited {
    session_id: String,
    tool_name: String,
    tool_input: File,
}

#[derive(Deserialize)]
struct File {
    file_path: PathBuf,
}

fn deliver(hand: &mut Hand<'_>, edited: &Edited) -> anyhow::Result<()> {
    if !TOOLS.contains(&edited.tool_name.as_str()) {
        return Ok(());
    }
    let Some(effect) = effect_of_this_process() else {
        return Ok(());
    };
    let Some(session) = offered::session(hand.state_dir(), effect)? else {
        return Ok(());
    };
    let Some(path) = hand
        .root()
        .ok()
        .and_then(|root| below(root, &edited.tool_input.file_path))
    else {
        return Ok(());
    };
    let (unit, _) = hand.tracker().show(UnitId(session.unit))?;
    let arm = second_arm::arm_of(hand.state_dir(), &unit)?
        .map_err(|unknown| anyhow::anyhow!(unknown.in_a_payload()))?;
    let called_for: Vec<&Guide> = arm.guides.on_edit_of(&path).collect();
    if called_for.is_empty() {
        return Ok(());
    }
    let had = delivered_to(hand.state_dir(), &edited.session_id)?;
    let new: Vec<&Guide> = called_for
        .into_iter()
        .filter(|guide| !had.iter().any(|name| name == guide.name))
        .collect();
    if new.is_empty() {
        return Ok(());
    }
    let answer = answer(&new);
    hand.show(&answer.to_string(), &answer)?;
    for guide in new {
        tracing::info!(
            name: DELIVERED,
            unit = session.unit,
            attempt = session.attempt,
            effect = session.effect,
            session = edited.session_id,
            guide = guide.name,
            path = %path.display(),
            "guide.delivered"
        );
    }
    Ok(())
}

fn effect_of_this_process() -> Option<i64> {
    std::env::var(lane::WF_EFFECT).ok()?.parse().ok()
}

fn answer(guides: &[&Guide]) -> Value {
    let bodies: Vec<&str> = guides.iter().map(|guide| guide.body).collect();
    json!({
        "hookSpecificOutput": {
            "hookEventName": "PostToolUse",
            "additionalContext": bodies.join("\n\n"),
        },
    })
}

fn below(root: &Path, file: &Path) -> Option<PathBuf> {
    let file = root.join(file);
    let real = file.canonicalize().unwrap_or(file);
    real.strip_prefix(root).ok().map(Path::to_path_buf)
}

fn delivered_to(state_dir: &Path, session: &str) -> anyhow::Result<Vec<String>> {
    let events = logdb::Reader::open(&wf::log_path(state_dir), None)?
        .events(&logdb::Filter {
            name: Some(DELIVERED.to_owned()),
            limit: u32::MAX,
            ..logdb::Filter::default()
        })
        .context("cannot read which guides the session was given")?;
    Ok(events
        .iter()
        .filter(|event| event.fields["session"] == session)
        .filter_map(|event| event.fields["guide"].as_str().map(str::to_owned))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guide::{Guides, Moment};

    #[test]
    fn input_that_is_no_finished_edit_is_not_read() {
        for input in [
            "",
            "{",
            "[]",
            r#"{"hook_event_name":"PreToolUse","tool_input":{"file_path":"a"}}"#,
            r#"{"hook_event_name":"PostToolUse","session_id":"s","tool_name":"Bash","tool_input":{"command":"a"}}"#,
            r#"{"hook_event_name":"Stop","session_id":"s"}"#,
        ] {
            assert!(hook_input(input.as_bytes()).is_none(), "{input:?}");
        }
    }

    #[test]
    fn a_guide_reads_the_same_on_edit_as_up_front() {
        let up_front = Guides::all_at(Moment::UpFront).offered(&[]);
        let on_edit = Guides::all_at(Moment::Edit);
        let given: Vec<&Guide> = on_edit
            .on_edit_of(Path::new("crates/machines/src/x.rs"))
            .collect();
        assert_eq!(given.len(), 1);
        let offer = up_front.iter().find(|offer| offer.name == given[0].name);
        assert_eq!(
            answer(&given)["hookSpecificOutput"]["additionalContext"].as_str(),
            offer.map(|offer| offer.text.as_str())
        );
    }
}
