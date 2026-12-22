#![deny(clippy::print_stdout, clippy::print_stderr)]

mod calls;
mod command;
mod detectors;
mod friction;
mod judged;

pub use crate::calls::{Call, Calls, Session, SessionCalls, StateLog};
pub use crate::command::register;
pub use crate::detectors::{DETECTORS, Detector};
pub use crate::friction::{Example, Friction, FrictionList, Kind, MAX_EXAMPLES, friction};
pub use crate::judged::{Coverage, NotJudged, Reason, UnjudgedSession};
