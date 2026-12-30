use std::path::PathBuf;

use lane::{OwnerChecks, OwnerScope, PARTS_AT_A_STOP};
use serde::{Deserialize, Serialize};

use super::kept::KeptForSession;
use super::{Answer, App, Event, Handler, Moment, sent_by_a_program};
use crate::commands::open_store_reporting_moves;
use crate::hand::Hand;

pub const NAME: &str = "what was checked";
pub const HANDLER: Handler = Handler::WithoutStore(tell_the_person);
const DIR: &str = "checked-lines";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SinceThePrompt {
    files_at_the_prompt: Option<Files>,
    ran_what_may_write: bool,
    last_shown: Option<Shown>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Files {
    checkout: PathBuf,
    tree: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Shown {
    tree: String,
    line: String,
}

pub fn where_it_shows() -> String {
    let shown_in: Vec<String> = <App as clap::ValueEnum>::value_variants()
        .iter()
        .filter(|app| app.shows_the_person_a_line_at_a_stop())
        .map(ToString::to_string)
        .collect();
    let shown_in = match shown_in.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, others)) => format!("{} and {last}", others.join(", ")),
        None => String::from("no app"),
    };
    format!(
        "the line a person sees on what was checked when a session stops appears in {shown_in} only: another app has no hook of wf's that can show it, so there nothing appears\n"
    )
}

fn tell_the_person(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    if event.step.is_some() || !event.app.shows_the_person_a_line_at_a_stop() {
        return Ok(Answer::Nothing);
    }
    let kept = KeptForSession::in_folder(hand.state_dir(), DIR, &event.session);
    match &event.moment {
        Moment::PromptSent { prompt } if !sent_by_a_program(prompt) => {
            note_the_files(&kept, hand)?;
        }
        Moment::AfterTool { call, .. } if !event.app.only_reads(call) => {
            if !kept.read::<SinceThePrompt>()?.ran_what_may_write {
                note(&kept, hand, |since| since.ran_what_may_write = true)?;
            }
        }
        Moment::Stops { .. } => return line_at_a_stop(&kept, hand),
        _ => {}
    }
    Ok(Answer::Nothing)
}

fn note(
    kept: &KeptForSession,
    hand: &Hand<'_, ()>,
    change: impl FnOnce(&mut SinceThePrompt),
) -> anyhow::Result<()> {
    let _locked = kept.lock()?;
    let mut since: SinceThePrompt = kept.read().unwrap_or_default();
    change(&mut since);
    kept.write(&since, hand.now())
}

fn note_the_files(kept: &KeptForSession, hand: &Hand<'_, ()>) -> anyhow::Result<()> {
    note(kept, hand, |since| {
        since.files_at_the_prompt = None;
        since.ran_what_may_write = false;
    })?;
    let Ok(checkout) = hand.root() else {
        return Ok(());
    };
    let files = Files {
        checkout: checkout.to_path_buf(),
        tree: scope_of(checkout.to_path_buf(), hand).files_as_they_stand()?,
    };
    note(kept, hand, |since| since.files_at_the_prompt = Some(files))
}

fn scope_of(checkout: PathBuf, hand: &Hand<'_, ()>) -> OwnerScope {
    OwnerScope::new(checkout, Vec::new(), None)
        .with_checks(hand.operator_checks().to_vec())
        .with_checks_by_eye(hand.checks_by_eye.clone())
}

fn line_at_a_stop(kept: &KeptForSession, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let since: SinceThePrompt = kept.read()?;
    let Some(before) = since
        .files_at_the_prompt
        .filter(|files| since.ran_what_may_write && files.checkout.is_dir())
    else {
        return Ok(Answer::Nothing);
    };
    let scope = scope_of(before.checkout, hand);
    if scope.files_as_they_stand()? == before.tree {
        return Ok(Answer::Nothing);
    }
    let mut store = open_store_reporting_moves(hand.state_dir(), hand.now())?;
    let verified = scope.verified(
        &mut store,
        &*jobs::job_runner()?,
        hand.now(),
        &hand.default_branch.of(&scope.checkout),
        &OwnerChecks::new(),
        PARTS_AT_A_STOP,
    )?;
    let shown = Shown {
        line: verified.at_a_stop(),
        tree: verified.tree,
    };
    if since.last_shown.as_ref() == Some(&shown) {
        return Ok(Answer::Nothing);
    }
    let line = shown.line.clone();
    note(kept, hand, |since| since.last_shown = Some(shown))?;
    Ok(Answer::ForPerson(line))
}
