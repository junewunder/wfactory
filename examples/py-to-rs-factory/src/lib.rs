mod bench;
mod exchange;
mod functions;
mod library;
mod seed;

pub use bench::{Bench, Difference, Original, Verdict};
pub use exchange::{Exchanged, read_input, written_input};
pub use functions::{Listed, Listing, Raise, Reason};
pub use library::{
    FUNCTIONS, Function, Input, PACKAGE, Port, Ports, SOURCES, Value, Wrong, write_library,
};
pub use seed::{Seeded, seed};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
