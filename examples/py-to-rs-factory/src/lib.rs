mod bench;
mod functions;
mod library;
mod seed;

pub use bench::{Bench, Difference, Verdict};
pub use functions::{Listed, Listing, Raise, Reason};
pub use library::{FUNCTIONS, Function, Input, Port, Ports, SOURCES, Value, Wrong};
pub use seed::{Seeded, seed};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
