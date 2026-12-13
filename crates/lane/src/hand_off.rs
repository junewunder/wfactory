use tracker::{CandidateId, HandOff, Tracker};

use crate::check::{Check, Checked};
use crate::start::StopAndWait;
use crate::workspace::Workspace;
use crate::{Cx, Error, Stop, candidate_ref};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandedOff {
    pub(crate) candidate: CandidateId,
    pub(crate) commit: String,
}

impl HandedOff {
    pub fn candidate(&self) -> CandidateId {
        self.candidate
    }

    pub fn commit(&self) -> &str {
        &self.commit
    }
}

impl Cx<'_> {
    pub fn hand_off(
        &mut self,
        workspace: &Workspace,
        checked: Checked,
        landing_checks: &[Check],
    ) -> Result<HandedOff, Stop> {
        self.unless_stopped()?;
        let git = self.git();
        let head = git.head(&workspace.path).map_err(Error::from)?;
        let clean = git.is_clean(&workspace.path).map_err(Error::from)?;
        if head != checked.commit() || !clean {
            return Err(Error::NotLandable {
                path: workspace.path.clone(),
                head,
                clean,
                checked: checked.commit().to_owned(),
            }
            .into());
        }
        StopAndWait {
            store: self.store,
            os: self.os,
            clock: self.clock,
            poll: self.settings.poll,
            stop_timeout: self.settings.stop_timeout,
            build: &self.settings.build,
        }
        .started_jobs_of(self.unit.id, self.attempt)?;
        let pinned = candidate_ref(self.unit.id, self.attempt);
        git.run(&self.repo.root, &["update-ref", &pinned, checked.commit()])
            .map_err(Error::from)?;
        let hand_off = HandOff {
            commit: checked.commit().to_owned(),
            base: workspace.base.clone(),
            checked: serde_json::to_value(&checked).map_err(Error::from)?,
            checks: serde_json::to_value(landing_checks).map_err(Error::from)?,
        };
        let now = self.clock.now();
        let (_, candidate) = Tracker::new(self.store)
            .hand_off(self.unit.id, self.attempt, &hand_off, now)
            .map_err(Stop::from_fence)?;
        Ok(HandedOff {
            candidate,
            commit: hand_off.commit,
        })
    }
}
