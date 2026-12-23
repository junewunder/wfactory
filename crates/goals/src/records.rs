use std::path::Path;

use experiments::Record;
use store::Store;
use tracker::Question;
use wf::{Tracker, Unit, anyhow};

use crate::free_text::Places;
use crate::grouped::Goals;
use crate::listing::Listing;
use crate::names::Names;
use crate::work::{Work, opened};

pub(crate) struct Records<'a> {
    pub store: Store,
    pub units: Vec<Unit>,
    pub questions: Vec<Question>,
    pub names: Names<'a>,
    pub goals: Goals,
}

impl<'a> Records<'a> {
    pub(crate) fn read(
        state_dir: &Path,
        listing: &Listing,
        experiments: &[Record],
        places: &'a Places,
    ) -> anyhow::Result<Records<'a>> {
        let mut store = opened(state_dir)?;
        let work = Work::of(&mut store)?;
        let units = Tracker::new(&mut store).list(None)?;
        let questions = Tracker::new(&mut store).questions()?;
        Ok(Records {
            names: Names::read(listing, &work, &units, &questions, experiments, places)?,
            goals: Goals::of(listing, &work, places),
            store,
            units,
            questions,
        })
    }
}
