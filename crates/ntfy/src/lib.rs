#![deny(clippy::print_stdout, clippy::print_stderr)]

mod command;
mod curl;
mod operator_file;
mod sender;
#[cfg(test)]
mod tests;

pub use crate::command::register;
