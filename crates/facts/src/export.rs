mod file;
mod own;
mod public;
mod seen;

use wf::Hand;

use crate::facts::Facts;
use crate::sessions::Sessions;

pub(crate) use self::file::{Exported, exported};
pub(crate) use self::own::OWN;
pub use self::public::About;
pub(crate) use self::public::Public;
pub use self::seen::Seen;

pub(crate) const FEWEST_SESSIONS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Counts {
    Sessions,
    SpreadOverSessions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedFigure {
    pub name: &'static str,
    pub says: &'static str,
    pub about_the_person: &'static str,
    pub counts: Counts,
}

pub struct Here<'a> {
    pub hand: &'a Hand<'a, ()>,
    pub sessions: &'a Sessions,
    pub facts: &'a [Facts],
}

#[derive(Clone, Copy)]
pub struct Figures {
    pub figures: &'static [SharedFigure],
    pub read: fn(&Here<'_>, &mut Seen<'_>) -> anyhow::Result<()>,
}
