use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use jiff::Timestamp;
use os::Os;

use super::Factory;
use crate::cli::StackLanderArgs;
use crate::commands::open_store;
use crate::output::Output;

impl Factory {
    pub(crate) fn land_stacks(
        &self,
        args: &StackLanderArgs,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let Some((check, gate_status)) = &self.stack_lander else {
            anyhow::bail!(crate::stack_lander::NOT_SET_UP);
        };
        let os = jobs::job_runner()?;
        if let Some(refused) = crate::up::needs_systemd(&*os, crate::up::Starting::Lander) {
            anyhow::bail!(refused);
        }
        std::fs::create_dir_all(state_dir)?;
        let mut store = open_store(state_dir, clock())?;
        let kept_by = match args.run {
            Some(run) => {
                let run = tracker::RunId(run);
                let member = lane::Member::StackLander;
                Some(crate::stack_lander::KeptBy {
                    run,
                    build: os::Build::running()?,
                    started_at: lane::member_started_at(&mut store, &*os, run, &member)?,
                })
            }
            None => None,
        };
        let held = match crate::stack_lander::hold(
            state_dir,
            &self.branch,
            kept_by.as_ref(),
            &mut store,
            args.idle,
        )? {
            Ok(held) => held,
            Err(let_go) => return Ok(crate::stack_lander::ended_between_gates(let_go)),
        };
        let _awake =
            crate::awake::stay_awake(&format!("the stack lander of {} is landing", self.branch));
        let root = crate::logging::main_checkout().context(
            "a stack lander lands on the branch of the git checkout it runs in, and this directory is not in one",
        )?;
        let state_dir = std::path::absolute(state_dir)?;
        let mut lander = self
            .lander_of_stacks(root.clone(), &state_dir, gate_status)
            .most(args.most)
            .a_lone_change_waits(self.stack_lander_waits_for_company.filter(|_| !args.once));
        let beside = self
            .settles_conflicts(&root, &state_dir, gate_status)?
            .filter(|_| !args.once)
            .map(|settles| settles.starts(args.idle));
        if let Some(beside) = &beside {
            lander = lander.takes_settled_conflicts_from(beside.conflicts());
        }
        let ended_by = crate::job::ending_signals()?;
        let mut gate = crate::stack_lander::GateJobs {
            kept_by,
            ..self.gate_jobs(&mut store, &*os, check, &state_dir, clock, &ended_by)
        };
        crate::stack_lander::land_and_give_back(&held, &mut lander, beside, &mut gate, args, out)
    }

    pub(crate) fn hand_over(
        &self,
        pull_request: u64,
        now: Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let root = crate::logging::main_checkout()?;
        let repo = self
            .hands_over_to(root)
            .context(crate::stack_lander::NOT_SET_UP)?;
        let handed = lane::hand_over(&self.gh, &repo, pull_request, now)?;
        out.show(&handed.map_err(anyhow::Error::msg)?)?;
        Ok(ExitCode::SUCCESS)
    }

    pub(super) fn repair_note(
        &self,
        (pull_request, text, send_back): (u64, &str, bool),
        root: std::path::PathBuf,
        acting: &tracker::Acting,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let repo = self.repo(root);
        let noted = lane::note_for_repair(&self.gh, &repo, pull_request, text, send_back, acting)?;
        out.show(&noted.map_err(anyhow::Error::msg)?)?;
        Ok(ExitCode::SUCCESS)
    }

    pub(super) fn hands_over_to(&self, root: std::path::PathBuf) -> Option<lane::Repo> {
        self.stack_lander.as_ref().map(|_| self.repo(root))
    }

    fn settles_conflicts(
        &self,
        root: &Path,
        state_dir: &Path,
        gate_status: &str,
    ) -> anyhow::Result<Option<crate::stack_lander::SettlesConflicts>> {
        let Some(with) = self.stack_lander_settles_with.clone() else {
            return Ok(None);
        };
        Ok(Some(crate::stack_lander::SettlesConflicts {
            os: jobs::job_runner()?,
            with,
            checks_reused_with: self.stack_lander_checks_reused_with.clone(),
            gh: self.gh.clone(),
            repo: self.repo(root.to_path_buf()),
            state_dir: state_dir.to_path_buf(),
            gate_status: gate_status.to_owned(),
            keeps_at_most: *self.stack_lander_keeps,
            resolvers: self.stack_lander_resolvers.clone(),
            policy: self.stack_lander_policy(),
            env: self.passed_env(),
            poll: *self.poll,
        }))
    }

    pub(super) fn landing_limit(&self) -> jiff::SignedDuration {
        let settles = self.stack_lander_settles_with.is_some();
        let for_a_settling = settles.then_some(lane::A_SETTLING_IS_WAITED_FOR);
        lane::landing_limit(for_a_settling.max(*self.stack_lander_waits_for_company))
    }

    fn stack_lander_policy(&self) -> jobs::Policy {
        jobs::Policy {
            memory_reserve: *self.memory_reserve,
            machine_file: Some(jobs::machine_file()),
            ..jobs::Policy::default()
        }
    }

    fn lander_of_stacks(
        &self,
        root: std::path::PathBuf,
        state_dir: &Path,
        gate_status: &str,
    ) -> lane::StackLander {
        lane::StackLander::new(self.gh.clone(), self.repo(root), state_dir, gate_status)
            .most_ignored_bytes(*self.stack_lander_keeps)
            .quick_check_first(self.stack_lander_quick_check.is_some())
            .sorts_by_named_tests(self.stack_lander_named_tests.is_some())
            .toolchain(&self.stack_lander_toolchain, self.passed_env())
            .resolve_with(self.stack_lander_resolvers.clone())
            .home(std::env::var_os("HOME").map(std::path::PathBuf::from))
    }

    fn gate_jobs<'a>(
        &'a self,
        store: &'a mut store::Store,
        os: &'a dyn Os,
        check: &'a lane::RunCheck,
        state_dir: &Path,
        clock: &'a dyn Fn() -> Timestamp,
        ended_by: &'a std::sync::mpsc::Receiver<i32>,
    ) -> crate::stack_lander::GateJobs<'a> {
        crate::stack_lander::GateJobs {
            store,
            os,
            policy: self.stack_lander_policy(),
            check,
            quick_check: self.stack_lander_quick_check.as_ref(),
            named_tests: self.stack_lander_named_tests.as_ref(),
            reused_check: None,
            same_check: &self.stack_lander_same_check,
            env: self.passed_env(),
            output_dir: state_dir.join(lane::JOBS_DIR),
            poll: *self.poll,
            room_poll: lane::DEFAULT_ROOM_POLL,
            clock,
            ended_by,
            ended: None,
            round_failed: false,
            kept_by: None,
        }
    }

    pub(super) fn lacks_a_stack_lander(&self, keeps_one: bool) -> bool {
        self.stack_lander.is_some() && !keeps_one
    }
}

#[cfg(test)]
mod tests {
    use test_services::Scripted;

    use super::Factory;
    use crate::factory::up::tests::{asks_no_worker, open_run, up_of};

    fn runs(name: &str) -> lane::RunCheck {
        lane::RunCheck {
            name: String::from(name),
            command: vec![format!("run-{name}")],
            time_limit: jiff::SignedDuration::from_mins(5),
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
            must_run_tests: lane::MustRunTests::OnATarget,
        }
    }

    fn lands_stacks() -> Factory {
        asks_no_worker().stack_lander(runs("suite"), "gate")
    }

    #[test]
    fn up_says_a_run_without_the_stack_lander_needs_another_machine_that_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let os = Scripted::new();
        let says_so = |factory: &Factory, words: &[&str]| {
            let said = up_of(factory, &os, dir.path(), words).unwrap();
            let keeps = said.contains(", keeping the stack lander");
            assert_eq!(keeps, open_run(dir.path()).unwrap().stack_lander, "{said}");
            said.contains(crate::up::NO_STACK_LANDER)
        };
        assert!(!says_so(&asks_no_worker(), &["--lanes", "1"]));
        assert!(says_so(&lands_stacks(), &[]));
        assert!(!says_so(&lands_stacks(), &["--stack-lander"]));
        assert!(!says_so(&lands_stacks(), &["--lanes", "2"]));
        assert!(says_so(&lands_stacks(), &["--stack-lander=false"]));
    }

    #[test]
    fn landing_stalls_only_after_the_longest_a_finished_change_may_be_held_back() {
        let company = lane::A_SETTLING_IS_WAITED_FOR * 2;
        let settles = || lands_stacks().stack_lander_settles_conflicts_with(runs("settle"));
        for (factory, held) in [
            (lands_stacks(), jiff::SignedDuration::ZERO),
            (settles(), lane::A_SETTLING_IS_WAITED_FOR),
            (settles().stack_lander_waits_for_company(company), company),
        ] {
            assert_eq!(factory.landing_limit(), lane::LANDING_LIMIT + held);
        }
    }

    #[test]
    fn the_stack_lander_gets_the_resolvers_its_factory_names() {
        let dir = tempfile::tempdir().unwrap();
        let list = lane::Resolver::new("list", ["list.txt"], |_, _| Ok(())).unwrap();
        let factory = lands_stacks().stack_lander_resolves_with(vec![list.clone()]);
        let lander = factory.lander_of_stacks(dir.path().to_path_buf(), dir.path(), "gate");
        assert_eq!(lander.resolvers(), std::slice::from_ref(&list));
        assert_eq!(
            factory.default_branch().resolvers,
            std::slice::from_ref(&list)
        );
        assert_eq!(
            factory.settings("lane", Vec::new()).resolvers,
            [list],
            "a lane numbers what a session merged by itself"
        );
    }

    #[test]
    fn the_stack_lander_knows_its_toolchain_only_from_the_command_its_factory_names() {
        let dir = tempfile::tempdir().unwrap();
        let knows = |factory: Factory| {
            factory
                .lander_of_stacks(dir.path().to_path_buf(), dir.path(), "gate")
                .knows_its_toolchain()
        };
        assert!(!knows(lands_stacks()));
        assert!(knows(
            lands_stacks().stack_lander_toolchain(&["compiler", "--version"])
        ));
    }

    #[test]
    fn the_stack_lander_runs_the_quick_check_its_factory_names_and_none_unasked() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = super::open_store(dir.path(), jiff::Timestamp::UNIX_EPOCH).unwrap();
        let (_signals, ended_by) = std::sync::mpsc::channel();
        let os = Scripted::new();
        let quick = runs("quick");
        for (factory, named) in [
            (lands_stacks(), None),
            (
                lands_stacks().stack_lander_quick_check(quick.clone()),
                Some(&quick),
            ),
        ] {
            let (check, _) = factory.stack_lander.as_ref().unwrap();
            let clock = || jiff::Timestamp::UNIX_EPOCH;
            let jobs = factory.gate_jobs(&mut store, &os, check, dir.path(), &clock, &ended_by);
            assert_eq!(jobs.quick_check, named);
            let lander = factory.lander_of_stacks(dir.path().to_path_buf(), dir.path(), "gate");
            assert_eq!(lander.checks_quickly_first(), named.is_some());
        }
    }

    #[test]
    fn the_stack_lander_sorts_by_tests_only_where_its_factory_says_how_to_run_them() {
        let dir = tempfile::tempdir().unwrap();
        let sorts = |factory: Factory| {
            factory
                .lander_of_stacks(dir.path().to_path_buf(), dir.path(), "gate")
                .is_sorting_by_named_tests()
        };
        assert!(!sorts(lands_stacks()));
        let failed = lane::FailureNames::new("^failed: (.+)$").unwrap();
        assert!(sorts(
            lands_stacks().stack_lander_sorts_by_tests(failed, runs("tests"))
        ));
    }

    #[test]
    fn the_stack_gates_stand_for_the_checks_declared_the_same_and_named_tests_are_none_of_them() {
        let failed = lane::FailureNames::new("^failed: (.+)$").unwrap();
        let factory = lands_stacks()
            .stack_lander_takes_passes_of(runs("suite"))
            .stack_lander_takes_passes_of(runs("units_suite"))
            .stack_lander_quick_check(runs("quick"))
            .stack_lander_sorts_by_tests(failed, runs("tests"));
        let gates: Vec<(lane::RunCheck, Vec<String>)> = factory
            .stack_gates()
            .into_iter()
            .map(|gate| (gate.check, gate.stands_for))
            .collect();
        let names = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
        assert_eq!(
            gates,
            [
                (runs("suite"), names(&["suite", "units_suite"])),
                (runs("quick"), names(&["quick"])),
            ]
        );
    }

    #[test]
    fn the_stack_lander_looks_at_its_gates_as_often_as_its_factory_looks_at_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = super::open_store(dir.path(), jiff::Timestamp::UNIX_EPOCH).unwrap();
        let (_signals, ended_by) = std::sync::mpsc::channel();
        let every = jiff::SignedDuration::from_millis(250);
        let factory = lands_stacks().looks_at_jobs_every(every);
        let (check, _) = factory.stack_lander.as_ref().unwrap();
        let gate = factory
            .gate_jobs(
                &mut store,
                &test_services::Scripted::new(),
                check,
                dir.path(),
                &|| jiff::Timestamp::UNIX_EPOCH,
                &ended_by,
            )
            .poll;
        assert_eq!(gate, every);
    }
}
