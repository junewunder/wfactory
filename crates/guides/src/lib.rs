#![deny(clippy::print_stdout, clippy::print_stderr)]

mod checkout;
mod command;
mod correction;
mod cues;
mod given;
mod guide;
mod used;

use wf::Factory;
use wf::hook::Handler;

pub use crate::checkout::{InCheckout, in_checkout};
pub use crate::given::{EveryGuide, ForUnits, Given};
pub use crate::guide::{BODY_MAX_WORDS, Guide};

pub const NAME: &str = facts::GUIDES;

pub fn register(factory: Factory) -> Factory {
    register_for::<EveryGuide>(factory)
}

pub fn takes_corrections(factory: Factory) -> Factory {
    factory.tool(correction::tool())
}

pub fn register_for<U: ForUnits>(factory: Factory) -> Factory {
    let factory = factory.on_hook_where(
        NAME,
        given::is_called_for,
        Handler::WithoutStore(given::give::<U>),
    );
    let factory = together::register(factory).on_hook_where(
        facts::GUIDES_AFTER_SHELL,
        given::may_be_called_for_by_a_shell_call,
        Handler::WithoutStore(given::give_after_a_shell_call),
    );
    command::register(factory)
}
