use tracker::{CandidateId, HandOff, Tracker};

use crate::check::{Check, Checked, Judged};
use crate::scope::outside_its_scope;
use crate::session::Candidate;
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

const HAND_OFF: &str = "hand_off";

impl Cx<'_> {
    pub fn hand_off(
        &mut self,
        workspace: &Workspace,
        checked: Checked,
        landing_checks: &[Check],
    ) -> Result<HandedOff, Stop> {
        self.unless_stopped()?;
        self.unless_previewing_work(HAND_OFF)?;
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
        let scope = match (self.scopes, self.scope()?) {
            (Some(scopes), Some(scope)) => {
                let candidate = Candidate::of(checked.commit().to_owned());
                if self.next_check_is_fresh()? {
                    self.refuse_to_check_what_would_come_back(candidate.commit())?;
                }
                let record = self.check_what_changed(workspace, &candidate, scope.may_change())?;
                if record.judged != Judged::Pass {
                    let outside: Vec<&str> = record.outside.iter().map(String::as_str).collect();
                    return Err(Stop::OutsideScope {
                        scope: scope.name().to_owned(),
                        why: outside_its_scope(scopes, scope, &outside),
                    });
                }
                Some(scope.name().to_owned())
            }
            _ => None,
        };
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
        self.git()
            .run(&self.repo.root, &["update-ref", &pinned, checked.commit()])
            .map_err(Error::from)?;
        let hand_off = HandOff {
            commit: checked.commit().to_owned(),
            base: workspace.base.clone(),
            checked: serde_json::to_value(&checked).map_err(Error::from)?,
            checks: serde_json::to_value(landing_checks).map_err(Error::from)?,
            scope,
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
