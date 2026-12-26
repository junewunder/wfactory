#![deny(clippy::print_stdout, clippy::print_stderr)]

pub mod cargo;
mod checkout;
mod go;
mod javascript;
mod pytest;

pub use crate::cargo::job_target as cargo;
pub use crate::go::go_test;
pub use crate::javascript::{jest, vitest};
pub use crate::pytest::pytest;
