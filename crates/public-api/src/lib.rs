#![deny(clippy::print_stdout, clippy::print_stderr)]

mod api;
mod listing;
mod mentions;
mod shape;

pub use api::Api;
pub use listing::{Break, Listing};
