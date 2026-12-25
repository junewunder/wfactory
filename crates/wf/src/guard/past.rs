use std::path::{Path, PathBuf};

use super::{Asked, Edited, Guard, unless_it_panics};
use crate::hook::Event;
use crate::report::shell::normal;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InThePast {
    LetsItThrough,
    Stops,
    DependsOnTheStateThen,
}

impl<'a> Asked<'a> {
    fn in_the_past(event: &'a Event, checkouts: &'a [PathBuf]) -> Option<Asked<'a>> {
        Asked::of(event, None).map(|asked| Asked {
            checkouts_then: Some(checkouts),
            ..asked
        })
    }
}

impl Edited {
    pub(super) fn in_the_past(named: &Path, folder: &Path, checkouts: &[PathBuf]) -> Edited {
        let file = normal(&folder.join(named));
        let top = checkouts
            .iter()
            .map(PathBuf::as_path)
            .filter(|checkout| file.starts_with(checkout))
            .max_by_key(|checkout| checkout.as_os_str().len())
            .unwrap_or(folder);
        Edited {
            in_checkout: file.strip_prefix(top).ok().map(Path::to_path_buf),
            file,
        }
    }
}

impl Guard {
    pub fn on_a_past_call(
        &self,
        event: &Event,
        checkouts: &[PathBuf],
    ) -> anyhow::Result<InThePast> {
        let matches = unless_it_panics(|| {
            Asked::in_the_past(event, checkouts)
                .map_or(Ok(false), |asked| self.stops.matches(&asked))
        })?;
        Ok(match (matches, self.looks_again) {
            (false, _) => InThePast::LetsItThrough,
            (true, None) => InThePast::Stops,
            (true, Some(_)) => InThePast::DependsOnTheStateThen,
        })
    }
}
