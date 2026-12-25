#![deny(clippy::print_stdout, clippy::print_stderr)]

mod asked;
mod calls;
mod command;
mod git;
mod index;
mod kept;
mod look;
mod note;
mod on_disk;
mod path_text;
mod place;
mod whose;

use std::sync::{Mutex, PoisonError};

use wf::hook::{Answer, App, Call, Ended, Event, Handler, Moment, StartedBy};
use wf::{Factory, Hand};

use crate::calls::Calls;
use crate::kept::Folder;
use crate::look::Looker;

pub use crate::asked::{first_asked, transcript_of};
pub use crate::git::{Commit, commits_made, uncommitted};
pub use crate::kept::as_file_name;
pub use crate::note::{Changed, Content, LookedAfter, Note, Notes, Read, Session, Whose};
pub use crate::on_disk::content_of;
pub use crate::place::CHANGED_FILES;

pub const NAME: &str = "together";
pub const HANDLER: Handler = Handler::WithoutStore(note);

pub fn register(factory: Factory) -> Factory {
    factory.on_hook(NAME, HANDLER)
}

pub fn may_change_files(app: App, call: &Call) -> bool {
    command::may_change_files(app, call)
}

fn note(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    if is_of_a_lane(event) {
        return Ok(Answer::Nothing);
    }
    let folder = Folder::of(hand.state_dir());
    let session = Session::of(event);
    match &event.moment {
        Moment::SessionStarts(by) => {
            if *by != StartedBy::Compacted {
                Calls::give_up_those_of(&folder, &session, |_| true)?;
            }
            Looker::at_a_start(&folder, event)?;
        }
        Moment::BeforeTool(call) if command::may_change_files(event.app, call) => {
            Calls::begin(&folder, event, call)?;
        }
        Moment::AfterTool { .. } => {
            changed_by_this_call(event, hand)?;
        }
        Moment::PromptSent { .. } | Moment::Stops { .. } => {
            Calls::give_up_those_of(&folder, &session, |call| {
                call.subagent.is_none() && call.state.awaits_its_answer()
            })?;
        }
        Moment::SessionEnds => Calls::give_up_those_of(&folder, &session, |_| true)?,
        Moment::BeforeTool(_) => {}
    }
    Ok(Answer::Nothing)
}

static LOOKED: Mutex<Option<(Event, Vec<Changed>)>> = Mutex::new(None);

pub fn changed_by_this_call<S>(event: &Event, hand: &Hand<'_, S>) -> anyhow::Result<Vec<Changed>> {
    let Moment::AfterTool { call, ended } = &event.moment else {
        return Ok(Vec::new());
    };
    if is_of_a_lane(event) {
        return Ok(Vec::new());
    }
    let mut looked = LOOKED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((of, changed)) = &*looked
        && of == event
    {
        return Ok(changed.clone());
    }
    let changed = after(event, call, ended, hand)?;
    *looked = Some((event.clone(), changed.clone()));
    Ok(changed)
}

fn after<S>(
    event: &Event,
    call: &Call,
    ended: &Ended,
    hand: &Hand<'_, S>,
) -> anyhow::Result<Vec<Changed>> {
    let folder = Folder::of(hand.state_dir());
    let read = command::files_read(event, call, ended);
    let may_change = command::may_change_files(event.app, call);
    if read.is_empty() && !may_change {
        return Ok(Vec::new());
    }
    let locked = folder.lock()?;
    if !read.is_empty() {
        note::add_reads(&locked, &Session::of(event), read, hand.now())?;
    }
    if !may_change {
        return Ok(Vec::new());
    }
    Looker::after_a_call(&locked, event, (call, ended))
}

fn is_of_a_lane(event: &Event) -> bool {
    std::env::var_os(lane::WF_UNIT).is_some() || event.session.is_empty()
}
