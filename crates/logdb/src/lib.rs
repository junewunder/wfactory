#![deny(clippy::print_stdout, clippy::print_stderr)]

mod clock;
mod error;
mod functions;
mod hides;
mod layer;
mod left_out;
mod read;
mod remove;
mod schema;
mod tables;
mod unprepared;
mod writer;

use std::time::Duration;

pub use crate::error::Error;
pub use crate::hides::Hides;
pub use crate::layer::{Guard, Held, Layer, hold, open};
pub use crate::left_out::add_left_out;
pub use crate::read::{EventRow, Filter, Reader, Table};
pub use crate::remove::{Row, STILL_TO_BE_WRITTEN_ANEW, cut, remove, write_back};
pub use crate::schema::VERSION as SCHEMA_VERSION;
pub use crate::tables::{Column, Described, TimeUnit};

pub const OPEN_RETRIED_FOR: Duration = Duration::from_secs(5);
