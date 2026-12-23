mod bench;
mod draw;
mod exchange;
mod library;
mod recording;
mod seed;
mod source;

pub use bench::{AskedTwice, Bench, Case, Difference, Original, Verdict};
pub use draw::{GENERATOR, Kind, Plain, draw};
pub use exchange::{Exchanged, read_input, written_input};
pub use library::{FUNCTIONS, Function, Input, PACKAGE, Port, Ports, Value, Wrong, write_library};
pub use recording::Recording;
pub use seed::{Seeded, seed};
pub use source::{Described, Library};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
