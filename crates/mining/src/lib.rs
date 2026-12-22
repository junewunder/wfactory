#![deny(clippy::print_stdout, clippy::print_stderr)]

mod calls;
mod command;
mod detectors;
mod events;
mod friction;
mod offers;

pub use crate::calls::{Call, Calls, Session, StateLog};
pub use crate::command::register;
pub use crate::detectors::{DETECTORS, Detector};
pub use crate::events::{READ_EVENTS, ReadEvent, Writer};
pub use crate::friction::{Example, Friction, FrictionList, Kind, MAX_EXAMPLES, friction};
pub use crate::offers::{LoggedSession, NamedCommand, Offer, Offered};
