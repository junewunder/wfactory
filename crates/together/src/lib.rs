#![deny(clippy::print_stdout, clippy::print_stderr)]

mod asked;
mod beside;
mod calls;
mod cause;
mod changed_elsewhere;
mod command;
mod commits_made;
mod git;
mod index;
mod kept;
mod known;
mod logs;
mod look;
mod move_out;
mod moves;
mod note;
mod on_disk;
mod others;
mod own_call;
mod path_text;
mod place;
mod same_issue;
mod shared;
mod stashes;
mod state_text;
mod whose;
mod words;

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use wf::hook::{
    Answer, App, Call, Ended, Event, Handler, Moment, StartedBy, StateDir, sent_by_a_program,
};
use wf::{Factory, Hand};

use crate::calls::{Calls, Which};
use crate::kept::Folder;
use crate::look::{Looker, SeenAfterACall};

pub use crate::asked::{first_asked, transcript_of, typed_in_codex_session};
pub use crate::beside::{Beside, Claim, Compared};
pub use crate::git::{
    AUTHOR_AND_SUBJECT, Commit, Moved, branch, commits_made, kept_when_rewritten, last_commit_of,
    moves_of_head, uncommitted,
};
pub use crate::kept::as_file_name;
pub use crate::move_out::{MOVED_OUT, move_out_command};
pub use crate::note::{
    Changed, Committed, Content, Likely, LookedAfter, Made, MadeCommit, Note, Notes, Read, Session,
    Version, Whose, WorkOf,
};
pub use crate::on_disk::content_of;
pub use crate::others::{Left, Others, Worked};
pub use crate::path_text::AnyPath;
pub use crate::place::CHANGED_FILES;
pub use crate::same_issue::{SAME_ISSUE, register_same_issue};
pub use crate::shared::{SHARED_FILES, tells_of_shared_files};

pub const NAME: &str = "together";
pub const HANDLER: Handler = Handler::WithoutStore(note);
pub const HANDLER_IN_A_LANE: Handler = Handler::WithoutStore(keep);

pub fn register(factory: Factory) -> Factory {
    if factory.has_hook(NAME) {
        return factory;
    }
    factory
        .on_hook_where(NAME, is_concerned_by, HANDLER)
        .on_hook_where(
            MOVED_OUT,
            move_out::has_news_for,
            Handler::WithoutStore(move_out::tell_of_the_new_folder),
        )
}

pub fn tells_of_changes_elsewhere(factory: Factory) -> Factory {
    if factory.has_hook(changed_elsewhere::NAME) {
        return factory;
    }
    register(factory).on_hook_where(
        changed_elsewhere::NAME,
        changed_elsewhere::is_concerned_by,
        changed_elsewhere::HANDLER,
    )
}

pub fn may_change_files(app: App, call: &Call) -> bool {
    app.may_change_files(call)
}

pub fn typed_in(event: &Event) -> Option<&str> {
    match &event.moment {
        Moment::PromptSent { prompt }
            if event.step.is_none() && !is_of_a_lane(event) && !sent_by_a_program(prompt) =>
        {
            Some(prompt)
        }
        _ => None,
    }
}

pub fn looks_after(event: &Event) -> bool {
    matches!(&event.moment, Moment::AfterTool { call, .. } if may_change_files(event.app, call))
        && !is_of_a_lane(event)
}

fn is_concerned_by(event: &Event, state_dir: &StateDir) -> bool {
    !is_of_a_lane(event) && has_something_to_keep(event, state_dir)
}

pub fn concerned_in_a_lane(event: &Event, state_dir: &StateDir) -> bool {
    std::env::var_os(lane::WF_UNIT).is_some()
        && !event.session.is_empty()
        && has_something_to_keep(event, state_dir)
}

fn has_something_to_keep(event: &Event, state_dir: &StateDir) -> bool {
    let may_give_up = |which| {
        state_dir
            .find()
            .and_then(|dir| {
                Calls::has_some_to_give_up(&Folder::of(&dir), &Session::of(event), which)
            })
            .unwrap_or(true)
    };
    match &event.moment {
        Moment::SessionStarts(_) => true,
        Moment::BeforeTool(call) => may_change_files(event.app, call),
        Moment::AfterTool { call, ended } => {
            may_change_files(event.app, call) || !command::files_read(event, call, ended).is_empty()
        }
        Moment::PromptSent { .. } | Moment::Stops { .. } => {
            may_give_up(Which::AwaitedByTheSessionItself)
        }
        Moment::SessionEnds => may_give_up(Which::Unfinished),
    }
}

fn note(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    if is_of_a_lane(event) {
        return Ok(Answer::Nothing);
    }
    keep(event, hand)
}

fn keep(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let folder = Folder::of(hand.state_dir());
    let session = Session::of(event);
    match &event.moment {
        Moment::SessionStarts(by) => {
            if *by != StartedBy::Compacted {
                Calls::give_up_those_of(&folder, &session, Which::Unfinished)?;
            }
            Looker::at_a_start(&folder, event)?;
        }
        Moment::BeforeTool(call) if may_change_files(event.app, call) => {
            Calls::begin(&folder, event, call)?;
        }
        Moment::AfterTool { .. } => {
            look_once_after_this_call(event, hand)?;
        }
        Moment::PromptSent { .. } | Moment::Stops { .. } => {
            Calls::give_up_those_of(&folder, &session, Which::AwaitedByTheSessionItself)?;
        }
        Moment::SessionEnds => Calls::give_up_those_of(&folder, &session, Which::Unfinished)?,
        Moment::BeforeTool(_) => {}
    }
    Ok(Answer::Nothing)
}

pub fn was_refused(event: &Event, state_dir: &Path) -> anyhow::Result<()> {
    match &event.moment {
        Moment::BeforeTool(call) => Calls::give_up_one(&Folder::of(state_dir), event, call),
        _ => Ok(()),
    }
}

type Seen = Result<SeenAfterACall, String>;

static LOOKED: Mutex<Option<(Event, Seen)>> = Mutex::new(None);

pub fn changed_by_this_call<S>(event: &Event, hand: &Hand<'_, S>) -> anyhow::Result<Vec<Changed>> {
    if is_of_a_lane(event) {
        return Ok(Vec::new());
    }
    Ok(look_once_after_this_call(event, hand)?.changed)
}

fn look_once_after_this_call<S>(
    event: &Event,
    hand: &Hand<'_, S>,
) -> anyhow::Result<SeenAfterACall> {
    let Moment::AfterTool { call, ended } = &event.moment else {
        return Ok(SeenAfterACall::default());
    };
    let mut looked = LOOKED.lock().unwrap_or_else(PoisonError::into_inner);
    let seen = match looked.take() {
        Some((of, seen)) if of == *event => seen,
        _ => after(event, call, ended, hand).map_err(|error| format!("{error:#}")),
    };
    *looked = Some((event.clone(), seen.clone()));
    seen.map_err(anyhow::Error::msg)
}

fn after<S>(
    event: &Event,
    call: &Call,
    ended: &Ended,
    hand: &Hand<'_, S>,
) -> anyhow::Result<SeenAfterACall> {
    let folder = Folder::of(hand.state_dir());
    let read = command::files_read(event, call, ended);
    let may_change = may_change_files(event.app, call);
    if read.is_empty() && !may_change {
        return Ok(SeenAfterACall::default());
    }
    let locked = folder.lock()?;
    if !read.is_empty() {
        let read = read.into_keys().collect();
        note::add_reads(&locked, &Session::of(event), read, hand.now())?;
    }
    if !may_change {
        return Ok(SeenAfterACall::default());
    }
    Looker::after_a_call(&locked, event, (call, ended))
}

pub(crate) fn is_of_a_lane(event: &Event) -> bool {
    std::env::var_os(lane::WF_UNIT).is_some() || event.session.is_empty()
}
