use experiments::{Record, Slot, Trials};
use wf::anyhow::{Context, Error, Result, ensure};
use wf::{Hand, SignedDuration, Timestamp, Unit, UnitId};

use crate::experiment;
use crate::providers::CodexShare;
use crate::trial::TRIAL_WORKER;

pub const MODEL_TRIALS_IN_ONE_EXPERIMENT: usize = 36;
pub const MODEL_TRIALS_IN_SEVEN_DAYS: usize = 40;

const SEVEN_DAYS: SignedDuration = SignedDuration::from_hours(7 * 24);
const WHO_CHOSE_IT: &str =
    "The owner chose how many trials with a model worker may run unattended (#641)";

#[derive(Debug, Clone, Copy)]
pub struct Ceilings {
    pub in_one_experiment: usize,
    pub in_seven_days: usize,
}

impl Ceilings {
    pub const SET: Ceilings = Ceilings {
        in_one_experiment: MODEL_TRIALS_IN_ONE_EXPERIMENT,
        in_seven_days: MODEL_TRIALS_IN_SEVEN_DAYS,
    };
}

#[derive(Debug)]
pub enum Spends {
    NothingWithAScript,
    UsageOutsideAnyUnit,
    UsageInUnit(Box<Unit>),
}

impl Spends {
    pub fn of_this_process(hand: &mut Hand<'_>) -> Result<Spends> {
        if runs_a_script()? {
            return Ok(Spends::NothingWithAScript);
        }
        let Some(named) = std::env::var_os(lane::WF_UNIT) else {
            return Ok(Spends::UsageOutsideAnyUnit);
        };
        let named = named.to_string_lossy();
        let unit = named
            .parse()
            .map_err(Error::from)
            .and_then(|id| Ok(hand.tracker().show(UnitId(id))?.0))
            .with_context(|| {
                format!(
                    "{} is {named:?}, and this factory's tracker shows no such unit, so nothing says that a trial with a model worker was admitted here",
                    lane::WF_UNIT
                )
            })?;
        Ok(Spends::UsageInUnit(Box::new(unit)))
    }

    pub fn refuse_unadmitted(
        &self,
        experiment: Option<&Record>,
        slot: &Slot,
        trials: &Trials,
        now: Timestamp,
        ceilings: Ceilings,
    ) -> Result<()> {
        let Spends::UsageInUnit(unit) = self else {
            return Ok(());
        };
        let Unit {
            id, title, kind, ..
        } = &**unit;
        let works = experiment::worked_by(unit)?.with_context(|| {
            format!(
                "{title} (unit {id}) is of the kind {kind}, and inside a unit a trial with a model worker needs an experiment unit: ask the owner to admit the experiment as one"
            )
        })?;
        let record = experiment
            .filter(|record| record.id() == works)
            .with_context(|| {
                let asked = experiment.map_or_else(
                    || "outside any experiment".to_owned(),
                    |record| format!("of {}", record.title()),
                );
                format!(
                    "{title} (unit {id}) works the experiment {works}, and this trial is {asked}: a unit runs only the trials in its own experiment's plan, which experiment plan {works} lists"
                )
            })?;
        ensure!(
            record.plan(works.seed())?.iter().any(|it| it.takes(slot)),
            "the plan of {} has no trial of the case {} under the arm {}, repeat {}: run one that experiment plan {works} lists",
            record.title(),
            slot.case,
            slot.arm.name,
            slot.repeat
        );
        let in_it = trials
            .of_experiment(works)?
            .iter()
            .filter(|trial| trial.has_a_model_worker())
            .count();
        let lately = trials
            .all()?
            .iter()
            .filter(|trial| trial.has_a_model_worker())
            .filter(|trial| now.duration_since(trial.ended) <= SEVEN_DAYS)
            .count();
        tracing::info!(
            name: "trial.ceilings_read",
            unit = id.0,
            experiment = %works,
            in_one_experiment = in_it,
            in_one_experiment_at_most = ceilings.in_one_experiment,
            in_seven_days = lately,
            in_seven_days_at_most = ceilings.in_seven_days,
            "trial.ceilings_read"
        );
        ensure!(
            in_it < ceilings.in_one_experiment,
            "{} has {in_it} recorded trials with a model worker, and the ceiling for one experiment is {}. {WHO_CHOSE_IT}",
            record.title(),
            ceilings.in_one_experiment
        );
        ensure!(
            lately < ceilings.in_seven_days,
            "{lately} trials with a model worker ended in the last seven days, and the ceiling for any seven days is {}. {WHO_CHOSE_IT}",
            ceilings.in_seven_days
        );
        Ok(())
    }
}

fn runs_a_script() -> Result<bool> {
    let stands_in = std::env::var_os(TRIAL_WORKER).is_some_and(|program| !program.is_empty());
    let codex = CodexShare::from_env().map_err(Error::msg)?;
    Ok(stands_in && codex.is_none())
}

#[cfg(test)]
mod tests {
    use experiments::{Arm, Design, Ending, Id, New, Records, Trial, Usage, Verdict, Worker};
    use wf::{UnitState, Value, json};

    use super::*;

    const OF_TWO: Ceilings = Ceilings {
        in_one_experiment: 2,
        in_seven_days: 2,
    };
    const MANY: usize = 100;
    const NOW: &str = "2026-01-20T12:00:00Z";
    const EARLIER_TODAY: &str = "2026-01-20T10:00:00Z";
    const SEVEN_DAYS_AGO: &str = "2026-01-13T12:00:00Z";
    const JUST_LONGER_AGO: &str = "2026-01-13T11:59:59Z";
    const A_SECOND_LATER: &str = "2026-01-20T12:00:01Z";

    struct World {
        _dir: tempfile::TempDir,
        records: Records,
        trials: Trials,
    }

    impl World {
        fn new() -> World {
            let dir = tempfile::tempdir().unwrap();
            let at = |name: &str| dir.path().join(name);
            World {
                records: Records::of_checkout(&at("checkout")),
                trials: Trials::of_state_dir(&at("state")),
                _dir: dir,
            }
        }

        fn starts(&self, name: &str) -> Record {
            let new = New {
                name: name.to_owned(),
                question: String::from("Does it help?"),
                goal: "#12".parse().unwrap(),
                parent: None,
                targets: None,
            };
            let id = self.records.create(&new).unwrap().id();
            let design = Design {
                baseline: Some(String::from("none")),
                change: Some(String::from("one")),
                session_budget: Some(90),
                stop_rule: Some(String::from("stop")),
                cases: vec![String::from("greet")],
                baseline_arm: Some(String::from("minimal")),
                changed_arm: Some(String::from("current")),
                repeats: Some(9),
            };
            self.records.start(id, design).unwrap()
        }

        fn records_one(
            &self,
            experiment: Option<Id>,
            repeat: u32,
            scripted: bool,
            ended: &str,
        ) -> Trial {
            let slot = slot("greet", "current", repeat);
            let trial = Trial {
                experiment,
                case: slot.case,
                case_fingerprint: None,
                arm: slot.arm,
                repeat: slot.repeat,
                worker: Worker {
                    name: String::from("made-up"),
                    model: None,
                    settings: Default::default(),
                    scripted,
                },
                factory_build: String::from("made-up"),
                sessions: Vec::new(),
                started: ended.parse().unwrap(),
                ended: ended.parse().unwrap(),
                ending: Ending {
                    how: String::from("cant"),
                    why: None,
                },
                verdict: Verdict::Fail,
                usage: Usage::UNREPORTED,
                evidence: String::from("/made-up"),
                facts: Default::default(),
            };
            self.trials.append(&trial, &self.records).unwrap();
            trial
        }

        fn says(
            &self,
            unit: Unit,
            experiment: Option<&Record>,
            slot: &Slot,
            ceilings: Ceilings,
        ) -> String {
            self.says_at(NOW, unit, experiment, slot, ceilings)
        }

        fn says_at(
            &self,
            now: &str,
            unit: Unit,
            experiment: Option<&Record>,
            slot: &Slot,
            ceilings: Ceilings,
        ) -> String {
            Spends::UsageInUnit(Box::new(unit))
                .refuse_unadmitted(
                    experiment,
                    slot,
                    &self.trials,
                    now.parse().unwrap(),
                    ceilings,
                )
                .map_or_else(|error| format!("{error:#}"), |()| String::from("admitted"))
        }

        fn says_of_the_next(&self, experiment: &Record, ceilings: Ceilings) -> String {
            self.says(
                works(experiment.id()),
                Some(experiment),
                &slot("greet", "current", 9),
                ceilings,
            )
        }
    }

    fn slot(case: &str, arm: &str, repeat: u32) -> Slot {
        Slot {
            case: case.to_owned(),
            arm: Arm {
                name: arm.to_owned(),
                fingerprint: String::from("made-up"),
            },
            repeat: repeat.try_into().unwrap(),
        }
    }

    fn unit(kind: &str, payload: Value) -> Unit {
        Unit {
            id: UnitId(7),
            title: String::from("Made-up unit"),
            body: String::new(),
            kind: kind.to_owned(),
            state: UnitState::Claimed,
            attempt: 1,
            holder: None,
            lease_until: None,
            created_at: Timestamp::UNIX_EPOCH,
            refusals: 0,
            candidate: None,
            starts_from: None,
            payload,
            key: None,
            labels: Vec::new(),
            priority: 0,
        }
    }

    fn works(experiment: Id) -> Unit {
        let issue = json!({ "repo": "o/r", "number": 7 });
        unit(
            "experiment",
            json!({ "experiment": experiment, "issue": issue }),
        )
    }

    fn holds(said: &str, parts: &[&str]) {
        for part in parts {
            assert!(said.contains(part), "{part}: {said}");
        }
    }

    #[test]
    fn the_ceilings_are_the_numbers_the_owner_chose() {
        assert_eq!(
            [MODEL_TRIALS_IN_ONE_EXPERIMENT, MODEL_TRIALS_IN_SEVEN_DAYS],
            [36, 40],
            "How many trials with a model worker may run unattended is the owner's decision (#641): change a ceiling only in the change that carries out a new one, and give this test its numbers"
        );
    }

    #[test]
    fn the_36th_trial_in_one_experiment_starts_and_the_37th_is_refused() {
        let world = World::new();
        let experiment = world.starts("Made-up reminder");
        let records =
            |repeat| world.records_one(Some(experiment.id()), repeat, false, EARLIER_TODAY);
        for repeat in 1..=35 {
            records(repeat);
        }
        assert_eq!(
            world.says_of_the_next(&experiment, Ceilings::SET),
            "admitted"
        );
        records(36);
        holds(
            &world.says_of_the_next(&experiment, Ceilings::SET),
            &[
                "Made-up reminder (E-001) has 36",
                "the ceiling for one experiment is 36",
                "#641",
            ],
        );
    }

    #[test]
    fn the_41st_trial_in_seven_days_waits_until_the_oldest_is_more_than_seven_days_old() {
        let world = World::new();
        let [experiment, other] = ["Made-up reminder", "Made-up nudge"].map(|it| world.starts(it));
        world.records_one(Some(other.id()), 1, false, SEVEN_DAYS_AGO);
        for repeat in 2..=20 {
            world.records_one(Some(other.id()), repeat, false, EARLIER_TODAY);
        }
        for repeat in 1..=19 {
            world.records_one(Some(experiment.id()), repeat, false, EARLIER_TODAY);
        }
        assert_eq!(
            world.says_of_the_next(&experiment, Ceilings::SET),
            "admitted"
        );
        world.records_one(Some(experiment.id()), 20, false, EARLIER_TODAY);
        let says_at = |now| {
            world.says_at(
                now,
                works(experiment.id()),
                Some(&experiment),
                &slot("greet", "current", 9),
                Ceilings::SET,
            )
        };
        holds(
            &says_at(NOW),
            &["40 trials", "the ceiling for any seven days is 40", "#641"],
        );
        assert_eq!(says_at(A_SECOND_LATER), "admitted");
    }

    #[test]
    fn forty_scripted_trials_leave_a_trial_with_a_model_worker_allowed() {
        let world = World::new();
        let experiment = world.starts("Made-up reminder");
        for repeat in 1..=40 {
            world.records_one(Some(experiment.id()), repeat, true, EARLIER_TODAY);
        }
        assert_eq!(
            world.says_of_the_next(&experiment, Ceilings::SET),
            "admitted"
        );
    }

    #[test]
    fn only_a_unit_of_the_experiment_kind_runs_a_trial_with_a_model_worker() {
        let world = World::new();
        let experiment = world.starts("Made-up reminder");
        let payload = json!({ "experiment": experiment.id() });
        let said = world.says(
            unit("issue", payload),
            Some(&experiment),
            &slot("greet", "current", 1),
            Ceilings::SET,
        );
        holds(&said, &["of the kind issue", "needs an experiment unit"]);
    }

    #[test]
    fn a_trial_outside_the_units_plan_is_refused() {
        let world = World::new();
        let own = world.starts("Made-up reminder");
        let other = world.starts("Made-up nudge");
        let planned = slot("greet", "current", 9);
        let says = |experiment, slot: &Slot| world.says(works(own.id()), experiment, slot, OF_TWO);
        assert_eq!(says(Some(&own), &planned), "admitted");
        holds(&says(None, &planned), &["outside any experiment", "E-001"]);
        holds(
            &says(Some(&other), &planned),
            &["of Made-up nudge (E-002)", "works the experiment E-001"],
        );
        for unplanned in [
            slot("salute", "current", 1),
            slot("greet", "current+no-job-build", 1),
            slot("greet", "current", 10),
        ] {
            holds(
                &says(Some(&own), &unplanned),
                &[
                    "the plan of Made-up reminder (E-001) has no trial",
                    "experiment plan E-001",
                ],
            );
        }
    }

    #[test]
    fn the_third_trial_is_refused_under_a_ceiling_of_two_and_scripted_ones_are_not_counted() {
        let world = World::new();
        let experiment = world.starts("Made-up reminder");
        let records = |repeat, scripted| {
            world.records_one(Some(experiment.id()), repeat, scripted, EARLIER_TODAY)
        };
        for repeat in 1..=4 {
            records(repeat, true);
        }
        records(5, false);
        assert_eq!(world.says_of_the_next(&experiment, OF_TWO), "admitted");
        records(6, false);
        let one_experiment = Ceilings {
            in_seven_days: MANY,
            ..OF_TWO
        };
        holds(
            &world.says_of_the_next(&experiment, one_experiment),
            &[
                "Made-up reminder (E-001) has 2",
                "the ceiling for one experiment is 2",
                "#641",
            ],
        );
        let seven_days = Ceilings {
            in_one_experiment: MANY,
            ..OF_TWO
        };
        holds(
            &world.says_of_the_next(&experiment, seven_days),
            &["the ceiling for any seven days is 2", "#641"],
        );
    }

    #[test]
    fn the_weekly_ceiling_counts_every_experiment_and_none_that_ended_longer_ago() {
        let world = World::new();
        let [experiment, other] = ["Made-up reminder", "Made-up nudge"].map(|it| world.starts(it));
        world.records_one(Some(experiment.id()), 1, false, JUST_LONGER_AGO);
        world.records_one(Some(other.id()), 1, false, SEVEN_DAYS_AGO);
        assert_eq!(world.says_of_the_next(&experiment, OF_TWO), "admitted");
        world.records_one(None, 1, false, EARLIER_TODAY);
        holds(
            &world.says_of_the_next(&experiment, OF_TWO),
            &["2 trials", "the ceiling for any seven days is 2"],
        );
    }
}
