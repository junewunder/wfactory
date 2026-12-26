#![deny(clippy::print_stdout, clippy::print_stderr)]

mod ask;
mod asked;
mod asked_of_a_call;
mod checkout;
mod command;
mod correction;
mod covering;
mod cues;
mod default_branch;
mod examples;
mod given;
mod guide;
mod idle;
mod limits;
mod names;
mod nested;
mod notes;
mod part;
mod passages;
mod personal;
mod private;
mod quotes;
mod ranking;
mod retired;
mod tested;
mod tried;
mod used;

use instructions::document;
use wf::Factory;
use wf::hook::Handler;

pub use crate::ask::Docs;
pub use crate::checkout::{InCheckout, in_checkout};
pub use crate::covering::{Change, Covering, ForFiles, for_changed, for_commit, for_files};
pub use crate::cues::failed::for_a_failure;
pub use crate::given::{EveryGuide, ForUnits, Given, WithInstructions};
pub use crate::guide::{BODY_MAX_WORDS, Guide};
pub use crate::limits::Limits;
pub use crate::part::PART;

pub const NAME: &str = facts::GUIDES;
const ASKED_FOR: &str = "guides-asked-for";

pub fn register(factory: Factory) -> Factory {
    register_for::<EveryGuide>(factory)
}

pub fn takes_corrections(factory: Factory) -> Factory {
    factory.tool(correction::tool())
}

pub fn answers_questions<D: Docs>(factory: Factory) -> Factory {
    factory.tool(ask::tool::<D>()).on_hook_where(
        ASKED_FOR,
        given::were_perhaps_asked_for,
        Handler::WithoutStore(given::note_those_asked_for),
    )
}

pub fn register_for<U: ForUnits>(factory: Factory) -> Factory {
    let factory = factory.on_hook_where(
        NAME,
        given::is_called_for::<U>,
        Handler::WithoutStore(given::give::<U>),
    );
    let factory = together::register(factory).on_hook_where(
        facts::GUIDES_AFTER_SHELL,
        given::may_be_called_for_by_a_shell_call,
        Handler::WithoutStore(given::give_after_a_shell_call::<U>),
    );
    let factory = factory.on_hook_where(
        facts::GUIDES_NOTES_IN_A_LANE,
        given::needs_notes_in_a_lane,
        together::HANDLER_IN_A_LANE,
    );
    command::register::<U>(factory.explains_failures(given::explain::<U>))
}
