mod bench;
mod exchange;
mod library;
mod seed;

pub use bench::{Bench, Difference, Original, Verdict};
pub use exchange::{Exchanged, read_input, written_input};
pub use library::{FUNCTIONS, Function, Input, PACKAGE, Port, Ports, Value, Wrong, write_library};
pub use seed::{Seeded, seed};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
