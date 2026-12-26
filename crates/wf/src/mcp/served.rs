use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Mutex, PoisonError};

use lane::{FilesCopies, OwnerChecks, OwnerScope, ReviewReader, SessionScope, Unanswered};
use os::Os;
use tracker::ServerWas;

use super::{OwnerText, Server, ThisCall};
use crate::asked_review::Reviewing;
use crate::jobs_heard::JobsHeard;
use crate::opened::Opened;
use crate::owner_take::Taking;

pub const NEEDS_A_UNIT: &str =
    "is for a session a lane started on a unit, and this session has none";

#[derive(Clone)]
pub enum Served {
    Lane(Box<SessionScope>),
    Owner(Box<OwnerSession>),
}

#[derive(Clone)]
pub struct OwnerSession {
    pub ids: lane::SessionIds,
    pub scope: OwnerScope,
    pub instructions: OwnerText,
    pub taking: Option<Taking>,
    pub started: StartedJobs,
    pub checks: OwnerChecks,
    pub repo: lane::Repo,
    pub session_lock: Option<Result<Arc<lane::NameGuard>, String>>,
    pub opened: Option<Opened>,
    pub hands_over_to: Option<lane::Repo>,
    pub command_from_any_folder: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedHere {
    pub run: String,
    pub job: jobs::JobId,
    pub unit: os::JobName,
}

#[derive(Debug, Clone, Default)]
pub struct StartedJobs(Arc<Mutex<Vec<StartedHere>>>);

impl StartedJobs {
    pub fn all(&self) -> Vec<StartedHere> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(super) fn remember(&self, job: StartedHere) {
        let mut started = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !started.iter().any(|known| known.job == job.job) {
            started.push(job);
        }
    }
}

impl StartedHere {
    pub(super) fn may_still_run(&self, os: &dyn Os) -> bool {
        !matches!(
            os.observe(&self.unit),
            os::Observed::Absent | os::Observed::Ended(_)
        )
    }
}

#[derive(Default)]
pub(crate) struct Followed {
    pub(crate) unanswered: Unanswered,
    pub(crate) checks: OwnerChecks,
    pub(crate) copies: FilesCopies,
}

impl Server<'_> {
    pub(crate) fn lending_what_it_follows<T>(
        &mut self,
        run: impl FnOnce(&mut Self, &mut Followed) -> T,
    ) -> T {
        let mut lent = Followed::default();
        self.swap_what_it_follows(&mut lent);
        let ended = catch_unwind(AssertUnwindSafe(|| run(self, &mut lent)));
        self.swap_what_it_follows(&mut lent);
        ended.unwrap_or_else(|panic| resume_unwind(panic))
    }

    fn swap_what_it_follows(&mut self, with: &mut Followed) {
        std::mem::swap(&mut self.unanswered, &mut with.unanswered);
        std::mem::swap(&mut self.copies, &mut with.copies);
        if let Served::Owner(owner) = &mut self.session {
            std::mem::swap(&mut owner.checks, &mut with.checks);
        }
    }

    pub(crate) fn reading_reviews<T>(
        &mut self,
        run: impl FnOnce(&mut Self, Option<&ReviewReader<'_>>) -> T,
    ) -> T {
        let reviewing = self.reviewing.take();
        let reader = reviewing.as_ref().map(Reviewing::reader);
        let ended = run(self, reader.as_ref());
        self.reviewing = reviewing;
        ended
    }

    pub fn remove_copies_left(&mut self) {
        if let Served::Owner(owner) = &self.session {
            self.copies = FilesCopies::new();
            let scope = owner.scope.clone();
            let removed = self.reading_reviews(|server, reader| {
                scope.remove_copies_left(&mut server.runner(), reader)
            });
            if let Err(error) = removed {
                tracing::warn!(name: "mcp.copies_not_removed", error = %error, "mcp.copies_not_removed");
            }
        }
    }

    pub fn stop_jobs_left_by_owner_sessions(&mut self) {
        self.goes_on_waiting();
        if let Served::Owner(_) = &self.session
            && let Err(error) = OwnerScope::stop_overrun(&mut self.runner())
        {
            tracing::warn!(
                name: "mcp.left_jobs_not_stopped",
                error = %error,
                "mcp.left_jobs_not_stopped"
            );
        }
    }

    pub fn goes_on_waiting(&mut self) {
        let Served::Owner(owner) = &self.session else {
            return;
        };
        let scope = owner.scope.clone();
        if let Err(error) = scope.goes_on_waiting(&mut self.runner()) {
            tracing::warn!(
                name: "mcp.waits_not_taken_over",
                error = %error,
                "mcp.waits_not_taken_over"
            );
        }
    }

    pub fn opened_session_was(&mut self, was: ServerWas) -> Option<tracker::OpenedSessionId> {
        let now = self.clock.now();
        let Served::Owner(owner) = &mut self.session else {
            return None;
        };
        let opened = owner.opened.as_mut()?;
        if was == ServerWas::Called
            && let Some(mark) = opened.fresh_mark(&self.state_dir, now)
        {
            return Some(mark.id);
        }
        opened.server_was(was, &mut self.store, &self.state_dir, now)
    }

    pub(super) fn unit_scope(&mut self) -> Result<SessionScope, String> {
        match &self.session {
            Served::Lane(scope) => Ok((**scope).clone()),
            Served::Owner(owner) if owner.taking.is_some() => self.owners_unit_scope(),
            Served::Owner(_) => Err(String::from(NEEDS_A_UNIT)),
        }
    }

    pub(super) fn note_a_wanted_call(&mut self, tool: &str) {
        let scope = match &self.session {
            Served::Lane(scope) => Some((**scope).clone()),
            Served::Owner(_) => self.held_scope(),
        };
        let Some(scope) = scope else {
            return;
        };
        if let Err(error) = scope.called(&mut self.store, tool, self.clock.now()) {
            tracing::warn!(
                name: "mcp.wanted_call_not_noted",
                unit = scope.unit.id.0,
                attempt = scope.attempt,
                effect = scope.effect,
                tool,
                why = %error,
                "mcp.wanted_call_not_noted"
            );
        }
    }

    pub(super) fn held_scope(&mut self) -> Option<SessionScope> {
        match &self.session {
            Served::Owner(owner) if owner.taking.is_some() => self.owners_unit_scope().ok(),
            _ => None,
        }
    }

    pub(super) fn session_heard_the_end_of(&self, job: jobs::JobId) {
        let is_cancelled = self.this_call.as_ref().is_some_and(ThisCall::is_cancelled);
        if let Served::Owner(owner) = &self.session
            && !is_cancelled
        {
            JobsHeard::by_the_session_of(&self.state_dir, &owner.scope)
                .add_or_log([job], self.clock.now());
        }
    }

    pub(crate) fn remember_started(&mut self, run: &str, job: jobs::JobId) {
        let loaded = self
            .store
            .sql()
            .map_err(jobs::Error::from)
            .and_then(|conn| jobs::load_job(conn, job));
        let Served::Owner(owner) = &self.session else {
            return;
        };
        match loaded {
            Ok(loaded) => owner.started.remember(StartedHere {
                run: run.to_owned(),
                job,
                unit: loaded.name,
            }),
            Err(error) => tracing::warn!(
                name: "mcp.started_job_not_remembered",
                job = job.0,
                why = %error,
                "mcp.started_job_not_remembered"
            ),
        }
    }
}
