use jiff::Timestamp;

use super::indexed::Indexed;
use crate::by_session::{Folder, OfASession, count, remove};
use crate::kept::Place;

pub const SEARCH_INDEX: Place = Place {
    name: "search-index",
    path: Indexed::FOLDER,
    holds: "what facts find looks in: what a person typed, the agent's last message of each turn, the names of the files each session changed and the subjects of its commits",
    typed_by_a_person: true,
    count: count::<Indexed>,
    remove: remove::<Indexed>,
};

pub type Index = Folder<Indexed>;

impl OfASession for Indexed {
    const FOLDER: &'static str = "search-index";

    fn session(&self) -> &str {
        &self.session
    }

    fn first(&self) -> Option<Timestamp> {
        self.first
    }

    fn last(&self) -> Option<Timestamp> {
        self.last
    }
}
