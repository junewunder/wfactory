use std::collections::BTreeMap;

use jiff::SignedDuration;
use lane::{
    CheckRunner, Clock, Judged, OnTheseFiles, OwnerCheckRun, OwnerChecks, OwnerScope, PassReuse,
    Repo, RunAsk,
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

pub struct Session<'a> {
    pub harness: &'a Harness,
    pub scope: OwnerScope,
    pub checks: OwnerChecks,
    pub unanswered: lane::Unanswered,
}

impl<'a> Session<'a> {
    pub fn of(harness: &'a Harness) -> Session<'a> {
        let scope = OwnerScope::new(
            harness.root.clone(),
            vec![lane::Run::from(&run_check("gate as a job", GATE))],
            Some(String::from("claude-session-1")),
        )
        .with_checks(vec![run_check(GATE, GATE)]);
        Session {
            harness,
            scope,
            checks: OwnerChecks::new(),
            unanswered: lane::Unanswered::new(),
        }
    }

    pub fn with_runner<T>(
        &mut self,
        work: impl FnOnce(
            &OwnerScope,
            &mut CheckRunner<'_>,
            &mut OwnerChecks,
            &mut lane::Unanswered,
        ) -> T,
    ) -> T {
        let mut store = self.harness.store();
        let env = BTreeMap::new();
        let mut runner = CheckRunner {
            store: &mut store,
            os: &*self.harness.os,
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
            check: String::from(GATE),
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
        std::fs::write(self.harness.root.join(file), text).unwrap();
    }

    pub fn started(&self) -> usize {
        self.harness.os.starts().len()
    }
}

pub fn passed(run: &OwnerCheckRun) -> (jobs::JobId, PassReuse) {
    match run {
        OwnerCheckRun::Ended {
            job,
            judged: Judged::Pass,
            reuse: Some(reuse),
            ..
        } => (*job, *reuse),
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
