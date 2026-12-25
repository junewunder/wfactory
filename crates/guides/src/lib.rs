#![deny(clippy::print_stdout, clippy::print_stderr)]

mod checkout;
mod command;
mod cues;
mod given;
mod guide;
mod used;

use wf::Factory;
use wf::hook::Handler;

pub use crate::checkout::{InCheckout, in_checkout};
pub use crate::given::{EveryGuide, ForUnits, Given};
pub use crate::guide::{BODY_MAX_WORDS, Guide};

pub const NAME: &str = "guides";

pub fn register(factory: Factory) -> Factory {
    register_for::<EveryGuide>(factory)
}

pub fn register_for<U: ForUnits>(factory: Factory) -> Factory {
    let factory = factory.on_hook_where(
        NAME,
        given::is_called_for,
        Handler::WithoutStore(given::give::<U>),
    );
    command::register(factory)
}
