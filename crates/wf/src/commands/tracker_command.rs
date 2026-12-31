mod add;
mod ask_holder;
mod call_off;
mod claim;
mod done;
mod drop;
mod edit;
mod exempt;
mod history;
mod kinds;
mod label;
mod list;
mod local_times;
mod needs;
mod note;
mod park;
mod plan;
mod prioritize;
mod questions;
mod recall;
mod requeue;
mod sessions;
mod show;
mod steps;
mod tell;
mod unchecked;
mod undo;
mod units;
mod wait;
mod when;
mod whereabouts;

use std::process::ExitCode;

use super::Call;
use crate::cli::{
    AddArgs, AnswerArgs, AskHolderArgs, ClaimArgs, DoneArgs, DropArgs, EditArgs, EscalateArgs,
    ExemptArgs, FinishArgs, LabelArgs, NeedArgs, NoteArgs, ParkArgs, PrioritizeArgs, RecallArgs,
    ReleaseArgs, RenewArgs, RequeueArgs, ShowArgs, StepsArgs, TellArgs, TrackerCommand, UndoArgs,
    UnexemptArgs, UnneedArgs, UnparkArgs, WaitArgs, WhenArgs, WithdrawArgs,
};
use crate::like::Given;
use add::add;
pub(crate) use add::{Start, pin_start};
use ask_holder::ask_holder;
use claim::{claim, escalate, finish, release, renew};
use done::done;
use drop::drop_unit;
use edit::{NewTextAsked, edit};
use exempt::{exempt, unexempt};
use label::label;
use lane::WhichAttempt;
use list::list;
use needs::{need, unneed};
use note::note;
use park::{park, unpark};
use prioritize::prioritize;
use questions::{answer, question, withdraw};
use recall::recall;
use requeue::requeue;
use show::show;
use steps::steps;
use tell::tell;
use tracker::NewPriority;
use undo::undo;
use wait::{Until, wait};
use when::{Asked, when};

pub(crate) use edit::{refuse_a_file_not_to_be_found_later, refuse_what_is_fixed};
pub use needs::PLAIN_WF_RUNS_NO_PROBES;
pub use wait::{NEEDS_SOMEBODY_EXIT, TIME_OVER_EXIT};

pub(super) fn execute_tracker(
    command: &TrackerCommand,
    call: Call<'_>,
) -> anyhow::Result<ExitCode> {
    let shown = match command {
        TrackerCommand::Wait(WaitArgs { ids, all, length }) => {
            let until = if *all { Until::All } else { Until::First };
            return wait(&call.units(ids)?, until, *length, call);
        }
        TrackerCommand::Add(AddArgs {
            file: Some(file),
            dry_run,
            ..
        }) => plan::add_plan(file, *dry_run, call),
        TrackerCommand::Add(AddArgs {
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
        }) => {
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
                like.as_ref().map(|unit| call.unit(unit)).transpose()?,
                &call.needed(needs)?,
                from.as_deref(),
                key.as_deref(),
                pictures,
                call,
            )
        }
        TrackerCommand::TakeUp { number, note, kind } => {
            add::take_up(*number, note, kind.as_deref(), call)
        }
        TrackerCommand::Label(LabelArgs { id, changes }) => label(call.unit(id)?, changes, call),
        TrackerCommand::Prioritize(PrioritizeArgs { id, priority, .. }) => {
            let new = priority.map_or(NewPriority::First, NewPriority::Exactly);
            prioritize(id, new, call)
        }
        TrackerCommand::Exempt(ExemptArgs { which, .. }) => exempt(which, call),
        TrackerCommand::Unexempt(UnexemptArgs { which, .. }) => unexempt(which, call),
        TrackerCommand::AskHolder(AskHolderArgs { which }) => ask_holder(which, call),
        TrackerCommand::List(args) => list(args, call),
        TrackerCommand::Show(ShowArgs { id }) => show(call.unit(id)?, call),
        TrackerCommand::Steps(StepsArgs { id, attempt, all }) => {
            let which = match (attempt, all) {
                (Some(attempt), _) => WhichAttempt::Number(*attempt),
                (None, true) => WhichAttempt::Every,
                (None, false) => WhichAttempt::Last,
            };
            steps(call.unit(id)?, which, call)
        }
        TrackerCommand::When(WhenArgs { all: true, .. }) => when(&Asked::EverythingQueued, call),
        TrackerCommand::When(WhenArgs { ids, all: false }) => {
            when(&Asked::Units(call.units(ids)?), call)
        }
        TrackerCommand::Need(NeedArgs { id, on }) => need(call.unit(id)?, &call.on(on)?, call),
        TrackerCommand::Unneed(UnneedArgs { id, on }) => {
            unneed(call.unit(id)?, &call.on(on)?, call)
        }
        TrackerCommand::Question(command) => question(command, call),
        TrackerCommand::Answer(AnswerArgs {
            question,
            key,
            note,
        }) => answer(question, key.as_deref(), note, call),
        TrackerCommand::Withdraw(WithdrawArgs { question, note }) => withdraw(question, note, call),
        TrackerCommand::Claim(ClaimArgs { holder, ttl }) => claim(holder, *ttl, call),
        TrackerCommand::Renew(RenewArgs { id, attempt, ttl }) => {
            renew(call.unit(id)?, *attempt, *ttl, call)
        }
        TrackerCommand::Finish(FinishArgs { id, attempt, note }) => {
            finish(call.unit(id)?, *attempt, note, call)
        }
        TrackerCommand::Release(ReleaseArgs {
            id,
            attempt,
            reason,
        }) => release(call.unit(id)?, *attempt, reason, call),
        TrackerCommand::Escalate(EscalateArgs {
            id,
            attempt,
            reason,
        }) => escalate(call.unit(id)?, *attempt, reason, call),
        TrackerCommand::Requeue(RequeueArgs {
            id,
            attempts,
            note,
            wait,
        }) => requeue(call.unit(id)?, *attempts, note, *wait, call),
        TrackerCommand::Note(NoteArgs { id, text, .. }) => note(call.unit(id)?, text, call),
        TrackerCommand::Edit(EditArgs {
            id,
            title,
            body,
            body_file,
            payload,
            note,
        }) => {
            let asked = NewTextAsked {
                title: title.as_deref(),
                body: body.as_deref(),
                body_file: body_file.as_deref(),
                payload: payload.as_deref(),
            };
            edit(call.unit(id)?, &asked, note, call)
        }
        TrackerCommand::Tell(TellArgs { id, text, .. }) => tell(call.unit(id)?, text, call),
        TrackerCommand::Recall(RecallArgs { id, note }) => recall(call.unit(id)?, note, call),
        TrackerCommand::Park(ParkArgs {
            id,
            length,
            note,
            wait,
        }) => park(id, *length, note, *wait, call),
        TrackerCommand::Unpark(UnparkArgs { id, note }) => unpark(id, note, call),
        TrackerCommand::Unchecked => unchecked::unchecked(call),
        TrackerCommand::Undo(UndoArgs { id, note }) => undo(call.unit(id)?, note, call),
        TrackerCommand::Done(DoneArgs {
            id,
            note,
            on_my_word,
        }) => done(call.unit(id)?, note, *on_my_word, call),
        TrackerCommand::Drop(DropArgs { id, note, wait }) => {
            drop_unit(call.unit(id)?, note, *wait, call)
        }
    };
    shown.map(|()| ExitCode::SUCCESS)
}
