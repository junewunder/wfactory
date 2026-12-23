use std::fmt;

use jiff::Timestamp;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Breach {
    pub title: &'static str,
    pub said: String,
    pub unit: Option<i64>,
    pub at: Option<Timestamp>,
}

impl fmt::Display for Breach {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.said)
    }
}
