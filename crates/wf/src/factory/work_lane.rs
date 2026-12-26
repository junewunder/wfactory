use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use lane::{Clock, Mode, Outcome, Settings, Settled, Setup, Stop};
use serde::Serialize;
use tracker::Tracker;

use super::{Factory, SystemClock};
use crate::cli::LaneArgs;
use crate::commands::open_store;
use crate::mcp::check_tools;
use crate::output::{Output, Render};
use crate::said_once::said_once;
use crate::schedule::LaneRun;
use crate::steps::LANE_IDLES_EVENT;

impl Factory {
    pub(super) fn work_lane(
        &self,
        args: &LaneArgs,
        state_dir: &Path,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let os = jobs::job_runner()?;
        if let Some(refused) = crate::up::needs_systemd(&*os, crate::up::Starting::Lane) {
            anyhow::bail!(refused);
        }
        let started_by_hand = args.run.is_none();
        if let Some(refused) = started_by_hand
            .then(|| crate::up::no_manager_for_the_jobs_of(&*os, crate::up::Starting::Lane))
            .flatten()
        {
            anyhow::bail!(refused);
        }
        let _name = lane::hold_name(state_dir, &args.name)?;
        let _awake = crate::awake::stay_awake(&format!("lane {} is working", args.name));
        let root = crate::logging::main_checkout().context(
            "a lane works the main git checkout of the directory it runs in, even from one of its worktrees",
        )?;
        check_tools(&self.tools).map_err(anyhow::Error::msg)?;
        if let Some(refused) = started_by_hand
            .then(|| self.unrunnable_requirements(&*os, crate::up::Starting::Lane))
            .flatten()
        {
            anyhow::bail!(refused);
        }
        self.refuse_no_base_to_land_on(crate::up::Starting::Lane, &root)?;
        if let Some(drift) = self.mcp_json_drift(Some(&root)) {
            out.show(&drift)?;
        }
        if let Some(drift) = self.codex_drift(Some(&root)) {
            out.show(&drift)?;
        }
        let exe = Factory::exe()?;
        let submit = vec![exe.clone(), String::from("submit")];
        let clock = SystemClock;
        let mut store = open_store(state_dir, clock.now())?;
        let repo = self.repo(root);
        let lane_root = repo.root.clone();
        let clock_now = || clock.now();
        let lane_run = LaneRun {
            exe: &exe,
            state_dir,
            root: &lane_root,
            holder: &args.name,
        };
        let run_due_between_polls = |store: &mut store::Store| match crate::schedule::run_one_due(
            store,
            &self.scheduled,
            &lane_run,
            &clock_now,
            out,
        ) {
            Ok(Some(name)) => lane::Between::Ran(name),
            Ok(None) => lane::Between::NothingDue,
            Err(error) => {
                tracing::warn!(
                    name: "schedule.between_polls_failed",
                    error = %error,
                    "schedule.between_polls_failed"
                );
                lane::Between::NothingDue
            }
        };
        let mut setup = Setup {
            store: &mut store,
            os: &*os,
            clock: &clock,
            worker: &**self.worker,
            named_workers: self.named_workers.clone(),
            repo,
            state_dir: state_dir.to_path_buf(),
            settings: Settings {
                session_path: self.session_path(state_dir, &exe)?,
                tools_command: self
                    .session_tools
                    .then(|| vec![exe.clone(), String::from("mcp")]),
                labels: args.labels(),
                build: os::Build::running()?.into(),
                ..self.settings(&args.name, submit)
            },
            passed_env: self.passed_env(),
            prepare: self.prepare,
            watched: lane::Watched::default(),
            between_polls: Some(&run_due_between_polls),
            kind: None,
            taken_by: None,
            scopes: self.scoped.clone(),
        };
        let run = args.run.map(tracker::RunId);
        setup.settings.run = run;
        let mut kind = self.kind_named(args.kind.as_deref())?;
        lane::end_waits_left_open(&mut setup)?;
        let mut said_it_idles = false;
        let mut serve = || -> anyhow::Result<ExitCode> {
            loop {
                if let Some(run) = run {
                    let found = tracker::Runs::new(setup.store).get(run)?;
                    let seat = tracker::lane_of_holder(&args.name).unwrap_or(u32::MAX);
                    setup.settings.labels = tracker::LabelFilter {
                        not: args.not.clone(),
                        ..found.labels_of(seat)
                    };
                    kind = self.kind_named(found.kind_of(seat).or(args.kind.as_deref()))?;
                    if lane::stops_claiming(&args.name, &found, clock.now()).is_some()
                        && Tracker::new(setup.store).held_by(&args.name)?.is_empty()
                        && !lane::finishes_waits(&mut setup, &found)?
                    {
                        return Ok(ExitCode::SUCCESS);
                    }
                }
                let ran_scheduled = crate::schedule::run_every_due(
                    setup.store,
                    &self.scheduled,
                    &lane_run,
                    &clock_now,
                    out,
                )?;
                setup.kind = Some(kind.clone());
                let settled = lane::work(&mut setup, &self.programs, Mode::Once)?;
                for one in &settled {
                    out.show(&SettledLine::of_a_lane(one))?;
                }
                said_it_idles &= settled.is_empty();
                let open_run = tracker::Runs::new(setup.store).open_run()?;
                let now = clock.now();
                let holds = lane::claim_holds(state_dir, open_run.as_ref(), now, &clock.zone());
                if settled.is_empty() && !ran_scheduled && holds.any() {
                    clock.sleep(holds.look_again_after(args.idle.unwrap_or(*self.idle), now));
                    continue;
                }
                if args.once || (settled.is_empty() && !ran_scheduled && args.until_empty) {
                    return Ok(ExitCode::SUCCESS);
                }
                if settled.is_empty() && !ran_scheduled {
                    if setup.watched.found_nothing() && !said_it_idles {
                        said_it_idles = true;
                        tracing::debug!(name: LANE_IDLES_EVENT, holder = args.name, "lane.idles");
                    }
                    clock.sleep(args.idle.unwrap_or(*self.idle));
                }
            }
        };
        let stopped = serve();
        let ended = lane::end_waits_left_open(&mut setup);
        let code = stopped?;
        ended?;
        Ok(code)
    }
}

#[derive(Debug, Serialize)]
pub(super) struct SettledLine {
    unit: i64,
    attempt: u32,
    outcome: &'static str,
    note: String,
}

impl SettledLine {
    fn of_a_lane(settled: &Settled) -> SettledLine {
        let line = SettledLine::from(settled);
        let quotes_no_session = matches!(
            &settled.ended,
            Ok(Outcome::Landed(_) | Outcome::HandedOff(_))
                | Err(Stop::ClaimLost
                    | Stop::Recalled
                    | Stop::NoProgram { .. }
                    | Stop::MissingCheckProgram(_)
                    | Stop::SessionsUsedUp(_)
                    | Stop::AllowanceUsedUp(_))
        );
        let says_only_how_it_ended = settled.settle == lane::settle_of(&settled.ended);
        if settled.wrote.is_err() || (quotes_no_session && says_only_how_it_ended) {
            line
        } else {
            let note = format!("tracker show {} says why", line.unit);
            SettledLine { note, ..line }
        }
    }
}

impl From<&Settled> for SettledLine {
    fn from(settled: &Settled) -> SettledLine {
        let note = match (&settled.settle, &settled.wrote) {
            (_, Err(error)) => format!("not recorded: {error}"),
            (lane::Settle::Finish { note, .. } | lane::Settle::HandedOff { note }, _) => {
                note.clone()
            }
            (lane::Settle::Release { reason } | lane::Settle::Escalate { reason }, _) => {
                reason.clone()
            }
            (lane::Settle::SetAside { note }, _)
            | (lane::Settle::Suspended { on: note }, _)
            | (lane::Settle::Drop { note }, _) => note.clone(),
            (lane::Settle::Nothing, _) => String::from("the claim was lost"),
        };
        SettledLine {
            unit: settled.unit.0,
            attempt: settled.attempt,
            outcome: settled.outcome_name(),
            note,
        }
    }
}

impl Render for SettledLine {
    fn human(&self) -> String {
        format!(
            "unit {} at attempt {}: {}",
            self.unit,
            self.attempt,
            said_once(self.outcome, &self.note)
        )
    }
}

#[cfg(test)]
mod tests {
    fn printed(settled: &lane::Settled) -> String {
        crate::output::Render::human(&super::SettledLine::of_a_lane(settled))
    }

    #[test]
    fn a_lane_prints_no_words_of_a_session_since_its_output_is_kept() {
        let prompt = || String::from("session with prompt = \"no greeting fits\"");
        for ended in [
            Err(lane::Stop::FromAnotherBuild {
                seq: 1,
                began_by: format!("wf build {}", os::Build::of(b"before")),
                build: os::Build::of(b"after"),
                journal: prompt(),
                program: prompt(),
            }),
            Err(lane::Stop::Diverged {
                seq: 1,
                unit: tracker::UnitId(4),
                attempt: 2,
                effect: 31,
                journal: prompt(),
                program: prompt(),
                hint: String::new(),
            }),
            Err(lane::Stop::CalledOff { why: prompt() }),
            Ok(lane::Outcome::Cant {
                why: String::from("no greeting fits"),
            }),
            Ok(lane::Outcome::HandedBack {
                why: String::from("no greeting fits"),
            }),
            Err(lane::Stop::Suspended {
                on: String::from("no greeting fits"),
            }),
        ] {
            let settled = lane::Settled {
                unit: tracker::UnitId(4),
                attempt: 2,
                settle: lane::settle_of(&ended),
                ended,
                wrote: Ok(None),
            };
            let outcome = settled.outcome_name();
            assert_eq!(
                printed(&settled),
                format!("unit 4 at attempt 2: {outcome}: tracker show 4 says why")
            );
        }
    }

    #[test]
    fn a_lane_prints_why_only_while_the_settle_says_no_more_than_how_the_program_ended() {
        let no_program = || {
            Err(lane::Stop::NoProgram {
                kind: String::from("chore"),
            })
        };
        let settled = |settle| lane::Settled {
            unit: tracker::UnitId(4),
            attempt: 2,
            settle,
            ended: no_program(),
            wrote: Ok(None),
        };
        assert_eq!(
            printed(&settled(lane::settle_of(&no_program()))),
            "unit 4 at attempt 2: no program for kind chore"
        );
        let called_off = lane::Settle::Release {
            reason: String::from("this attempt was called off: no greeting fits"),
        };
        assert_eq!(
            printed(&settled(called_off)),
            "unit 4 at attempt 2: no_program: tracker show 4 says why"
        );
    }

    #[test]
    fn an_owners_session_whose_unit_another_build_handed_back_hears_why_at_its_next_call() {
        let stop = || lane::Stop::FromAnotherBuild {
            seq: 1,
            began_by: format!("wf build {}", os::Build::of(b"before")),
            build: os::Build::of(b"after"),
            journal: String::from("session {}"),
            program: String::from("session {\"prompt\":\"new\"}"),
        };
        let settled = lane::Settled {
            unit: tracker::UnitId(4),
            attempt: 2,
            settle: lane::settle_of(&Err(stop())),
            ended: Err(stop()),
            wrote: Ok(None),
        };
        let line = crate::output::Render::human(&super::SettledLine::from(&settled));
        assert_eq!(
            line,
            format!("unit 4 at attempt 2: from_another_build: {}", stop())
        );
        assert!(line.contains("handed back without counting"), "{line}");
        assert!(
            line.contains(&os::Build::of(b"after").to_string()),
            "{line}"
        );
    }
}
