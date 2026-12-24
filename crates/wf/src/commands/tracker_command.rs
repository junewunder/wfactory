mod add;
mod claim;
mod drop;
mod exempt;
mod label;
mod list;
mod needs;
mod note;
mod park;
mod plan;
mod prioritize;
mod questions;
mod recall;
mod requeue;
mod show;
mod undo;
mod units;
mod when;

use tracker::UnitId;

use super::Call;
use crate::cli::TrackerCommand;
use crate::like::Given;
use add::add;
use claim::{claim, escalate, finish, release, renew};
use drop::drop_unit;
use exempt::{exempt, unexempt};
use label::label;
use list::list;
use needs::{need, unneed};
use note::note;
use park::{park, unpark};
use prioritize::prioritize;
use questions::{answer, question, withdraw};
use recall::recall;
use requeue::requeue;
use show::show;
use undo::undo;
use when::{Asked, when};

pub use needs::PLAIN_WF_RUNS_NO_PROBES;

pub(super) fn execute_tracker(command: &TrackerCommand, call: Call<'_>) -> anyhow::Result<()> {
    match command {
        TrackerCommand::Add {
            file: Some(file),
            dry_run,
            ..
        } => plan::add_plan(file, *dry_run, call),
        TrackerCommand::Add {
            title,
            like,
            body,
            kind,
            needs,
            from,
            payload,
            key,
            labels,
            priority,
            pictures,
            ..
        } => {
            let given = Given {
                title: title.as_deref(),
                body: body.as_deref(),
                kind: kind.as_deref(),
                payload: payload.as_ref(),
                labels,
                priority: *priority,
            };
            add(
                &given,
                like.map(UnitId),
                needs,
                from.as_deref(),
                key.as_deref(),
                pictures,
                call,
            )
        }
        TrackerCommand::Label { id, changes } => label(UnitId(*id), changes, call),
        TrackerCommand::Prioritize { id, priority, .. } => prioritize(UnitId(*id), *priority, call),
        TrackerCommand::Exempt { which, .. } => exempt(which, call),
        TrackerCommand::Unexempt { which, .. } => unexempt(which, call),
        TrackerCommand::List { state, labels, .. } => list(*state, labels, call),
        TrackerCommand::Show { id } => show(UnitId(*id), call),
        TrackerCommand::When { all: true, .. } => when(&Asked::EverythingQueued, call),
        TrackerCommand::When { ids, all: false } => when(
            &Asked::Units(ids.iter().copied().map(UnitId).collect()),
            call,
        ),
        TrackerCommand::Need { id, on } => need(UnitId(*id), on, call),
        TrackerCommand::Unneed { id, on } => unneed(UnitId(*id), on, call),
        TrackerCommand::Question(command) => question(command, call),
        TrackerCommand::Answer {
            question,
            key,
            note,
        } => answer(question, key.as_deref(), note, call),
        TrackerCommand::Withdraw { question, note } => withdraw(question, note, call),
        TrackerCommand::Claim { holder, ttl } => claim(holder, *ttl, call),
        TrackerCommand::Renew { id, attempt, ttl } => renew(UnitId(*id), *attempt, *ttl, call),
        TrackerCommand::Finish { id, attempt, note } => finish(UnitId(*id), *attempt, note, call),
        TrackerCommand::Release {
            id,
            attempt,
            reason,
        } => release(UnitId(*id), *attempt, reason, call),
        TrackerCommand::Escalate {
            id,
            attempt,
            reason,
        } => escalate(UnitId(*id), *attempt, reason, call),
        TrackerCommand::Requeue { id, note } => requeue(UnitId(*id), note, call),
        TrackerCommand::Note { id, text, .. } => note(UnitId(*id), text, call),
        TrackerCommand::Recall { id, note } => recall(UnitId(*id), note, call),
        TrackerCommand::Park { id, note } => park(UnitId(*id), note, call),
        TrackerCommand::Unpark { id, note } => unpark(UnitId(*id), note, call),
        TrackerCommand::Undo { id, note } => undo(UnitId(*id), note, call),
        TrackerCommand::Drop { id, note } => drop_unit(UnitId(*id), note, call),
    }
}
