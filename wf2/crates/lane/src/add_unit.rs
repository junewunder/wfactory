use tracker::{ADD_UNIT_STEP, AddUnitInput, Filed, NewUnit, UnitId};

use crate::{Cx, Error, Fence, Stop};

pub const LANDING_FILES_NO_UNITS: &str =
    "a landing files no units: file children before handing the candidate off";

fn refused(key: &str, error: tracker::Error) -> Stop {
    match error {
        tracker::Error::Sqlite(_) | tracker::Error::Store(_) => Stop::Broken(Error::Tracker(error)),
        other => Stop::ChildRefused {
            key: key.to_owned(),
            why: other.to_string(),
        },
    }
}

impl Cx<'_> {
    pub fn add_unit(&mut self, key: &str, new: &NewUnit<'_>) -> Result<UnitId, Stop> {
        if self.fence != Fence::Claim {
            return Err(Stop::ChildRefused {
                key: key.to_owned(),
                why: String::from(LANDING_FILES_NO_UNITS),
            });
        }
        tracker::refuse_unregistered(new.needs, &self.settings.probes)
            .map_err(|error| refused(key, error))?;
        let input = AddUnitInput::of(key, new);
        let parent = self.unit.id;
        let filed: Filed = self.step_in_store(ADD_UNIT_STEP, &input, |conn, now| {
            tracker::file_child(conn, parent, &input, now).map_err(|error| refused(key, error))
        })?;
        Ok(filed.unit)
    }
}
