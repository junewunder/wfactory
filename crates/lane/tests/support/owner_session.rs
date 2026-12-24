use std::collections::BTreeMap;
use std::path::Path;

use jiff::SignedDuration;
use lane::{
    CheckRunner, Clock, OnTheseFiles, OwnerCheckRun, OwnerChecks, OwnerScope, Repo, Run, RunAsk,
    RunCheck, Unanswered,
};

use super::Harness;

pub struct OwnerSession<'a> {
    harness: &'a Harness,
    pub scope: OwnerScope,
    checks: OwnerChecks,
    unanswered: Unanswered,
}

impl<'a> OwnerSession<'a> {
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
