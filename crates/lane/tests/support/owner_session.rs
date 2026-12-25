use std::collections::BTreeMap;
use std::path::Path;

use jiff::SignedDuration;
use lane::{
    CheckRunner, Clock, FinishedCheck, Judged, OnTheseFiles, OwnerCheckRun, OwnerChecks,
    OwnerScope, Repo, Reuse, Run, RunAsk, RunCheck, Unanswered,
};
use os::Observed;
use serde_json::{Value, json};
use tracker::Claim;

use super::{Harness, run_check};

pub const GATE: &str = "gate";
pub const NOTES: &str = "notes.txt";
pub const RUNNING: Observed = Observed::Running {
    pid: 9,
    memory_in_use: None,
};

pub struct OwnerSession<'a> {
    pub harness: &'a Harness,
    pub scope: OwnerScope,
    pub checks: OwnerChecks,
    unanswered: Unanswered,
}

impl<'a> OwnerSession<'a> {
    pub fn of(harness: &'a Harness) -> OwnerSession<'a> {
        OwnerSession::new(
            harness,
            &harness.root,
            "claude-session-1",
            run_check(GATE, GATE),
        )
    }

    pub fn new(
        harness: &'a Harness,
        checkout: &Path,
        holder: &str,
        check: RunCheck,
    ) -> OwnerSession<'a> {
        let as_a_job = Run {
            name: format!("{} as a job", check.name),
            ..Run::from(&check)
        };
        let scope = OwnerScope::new(
            checkout.to_path_buf(),
            vec![as_a_job],
            Some(holder.to_owned()),
        )
        .with_checks(vec![check]);
        OwnerSession {
            harness,
            scope,
            checks: OwnerChecks::new(),
            unanswered: Unanswered::new(),
        }
    }

    pub fn with_runner<T>(
        &mut self,
        work: impl FnOnce(&OwnerScope, &mut CheckRunner<'_>, &mut OwnerChecks, &mut Unanswered) -> T,
    ) -> T {
        self.with_runner_on(&*self.harness.os, work)
    }

    pub fn refused_under_the_supervisor<T: std::fmt::Debug>(
        &mut self,
        work: impl FnOnce(
            &OwnerScope,
            &mut CheckRunner<'_>,
            &mut OwnerChecks,
            &mut Unanswered,
        ) -> Result<T, lane::Error>,
    ) -> String {
        let supervisor = test_services::Scripted::called(os::JOB_SUPERVISOR);
        let refused = self.with_runner_on(&supervisor, work).unwrap_err();
        assert!(supervisor.starts().is_empty());
        refused.to_string()
    }

    fn with_runner_on<T>(
        &mut self,
        os: &dyn os::Os,
        work: impl FnOnce(&OwnerScope, &mut CheckRunner<'_>, &mut OwnerChecks, &mut Unanswered) -> T,
    ) -> T {
        let mut store = self.harness.store();
        let env = BTreeMap::new();
        let mut runner = CheckRunner {
            store: &mut store,
            os,
            clock: &*self.harness.clock,
            state_dir: &self.harness.state_dir,
            passed_env: &env,
            memory_reserve: 0,
            machine_file: None,
            stop_timeout: std::time::Duration::from_secs(10),
            poll: SignedDuration::from_secs(1),
            room_poll: SignedDuration::from_secs(1),
            prepare: None,
            max_attempts: tracker::DEFAULT_MAX_ATTEMPTS,
        };
        work(
            &self.scope,
            &mut runner,
            &mut self.checks,
            &mut self.unanswered,
        )
    }

    pub fn asks(&mut self, wait: SignedDuration, restart: bool) -> OwnerCheckRun {
        let ask = RunAsk {
            check: self.scope.may_run[0].run.name.clone(),
            wait,
            restart,
        };
        self.with_runner(|scope, runner, checks, unanswered| {
            scope.run_check(runner, &ask, checks, unanswered).unwrap()
        })
    }

    pub fn runs(&mut self) -> OwnerCheckRun {
        self.asks(SignedDuration::from_mins(5), false)
    }

    pub fn looks(&mut self) -> OwnerCheckRun {
        self.asks(SignedDuration::ZERO, false)
    }

    pub fn restarts(&mut self) -> OwnerCheckRun {
        self.asks(SignedDuration::from_mins(5), true)
    }

    pub fn needs(&self) -> OnTheseFiles {
        let needed = self
            .scope
            .needed_checks(
                &mut self.harness.store(),
                &*self.harness.os,
                self.harness.clock.now(),
                &Repo::new(&self.harness.root),
                &self.checks,
            )
            .unwrap();
        assert_eq!(needed.checks.len(), 1, "{needed:?}");
        needed.checks[0].on_these_files.clone()
    }

    pub fn writes(&self, file: &str, text: &str) {
        std::fs::write(self.scope.checkout.join(file), text).unwrap();
    }

    pub fn started(&self) -> usize {
        self.harness.os.starts().len()
    }
}

pub fn passed(run: &OwnerCheckRun) -> (jobs::JobId, Reuse) {
    match run {
        OwnerCheckRun::Ended(FinishedCheck {
            job,
            judged: Judged::Pass,
            reuse: Some(reuse),
            ..
        }) => (*job, *reuse),
        other => panic!("{other:?}"),
    }
}

pub fn reused(run: &OwnerCheckRun) -> jobs::JobId {
    match run {
        OwnerCheckRun::AlreadyPassed { earlier, .. } => earlier.job,
        other => panic!("{other:?}"),
    }
}

pub fn unit_judged(harness: &Harness, claim: &Claim, seq: i64, command: &[&str], said: &Value) {
    let input = json!({"name": GATE, "command": command, "commit": "c1"});
    let mut result = said.clone();
    result["check"] = json!(GATE);
    let sql = harness.sql();
    sql.execute(
        "INSERT INTO effect (unit, attempt, seq, kind, input, started_at) VALUES (?1, ?2, ?3, 'check', ?4, 0)",
        rusqlite::params![claim.unit.id.0, claim.attempt, seq, input.to_string()],
    )
    .unwrap();
    sql.execute(
        "UPDATE effect SET result = ?1, ended_at = ?2 WHERE id = ?3",
        rusqlite::params![
            result.to_string(),
            harness.clock.now().as_millisecond(),
            sql.last_insert_rowid()
        ],
    )
    .unwrap();
}
