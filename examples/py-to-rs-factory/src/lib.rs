mod bench;
mod library;
mod seed;

pub use bench::{Bench, Difference, Verdict};
pub use library::{FUNCTIONS, Function, Input, Port, Ports, Value, Wrong};
pub use seed::{Seeded, seed};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
