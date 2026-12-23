use std::path::Path;

use store::Store;
use tracker::Question;
use wf::{Tracker, Unit, anyhow};

use crate::grouped::Goals;
use crate::listing::Listing;
use crate::names::Names;
use crate::work::{Work, opened};

pub(crate) struct Records {
    pub store: Store,
    pub units: Vec<Unit>,
    pub questions: Vec<Question>,
    pub names: Names,
    pub goals: Goals,
}

impl Records {
    pub(crate) fn read(state_dir: &Path, listing: &Listing) -> anyhow::Result<Records> {
        let mut store = opened(state_dir)?;
        let work = Work::of(&mut store)?;
        let units = Tracker::new(&mut store).list(None)?;
        let questions = Tracker::new(&mut store).questions()?;
        Ok(Records {
            names: Names::read(listing, &work, &units, &questions)?,
            goals: Goals::of(listing, &work),
            store,
            units,
            questions,
        })
    }
}
