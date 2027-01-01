use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use cost::Usage;
use serde::Serialize;
use wf::anyhow::{Context, Result};
use wf::clap::{self, Args};
use wf::{Hand, SignedDuration, UnitId, json};

use crate::arm::CURRENT;
use crate::gate_time::{in_words, median};
use crate::handed_over::check_hours_of_units;
use crate::second_arm::journal::{self, Finished, Worked};
use crate::second_arm::share::{self, ENOUGH, Record, Records, Share};
use crate::second_arm::{
    LEAST, MOST, NAME, SHARE, SecondArm, WITHOUT_RULES_AND_FIRST_INPUTS, after_landing,
    with_journal,
};

#[derive(Args)]
#[command(
    about = "Compare the issues worked under a second arm with those worked under current, side by side",
    after_help = format!("{NAME} names the arm that works part of the issues, and {SHARE} the percentage it begins with, from {LEAST} to {MOST}. To start with an arm that gets no ground rules and is handed no inputs first, set {NAME}={WITHOUT_RULES_AND_FIRST_INPUTS} and run up. To change either on an open run, set it anew and run up with --change-setting {NAME} or --change-setting {SHARE}. Setting a share starts the count for its rule anew; the table still holds every unit picked for this second arm.\n\n{}\n\nA unit's arm is picked before its first session and kept for all its attempts. A unit whose payload names an arm is worked under that one and counted on neither side, as is one that had a session before the comparison began. While half the units are handed over after chosen tests, one unit in four is compared here. The others are for handed-over to compare, which leaves out every unit whose arm was picked here.\n\nFinished units are those that landed or are stuck now. A unit was sent back if a review asked for a fix, a failed check led to another session, or its pull request needed a fix for anything but a conflict. Sessions include reviews. Sessions, tokens and check hours are those of finished units, for each landed change; the hours are processor time of the unit's own checks and jobs, without the merge checks. Reverted counts landed changes that a landed tracker undo or a commit on the branch as last fetched takes back. Fixed later counts those whose issue or pull request is named by the issue of a later landed change with the label {}. Both read this machine's units only.", share::rule(), crate::DEFECT)
)]
pub struct Compare {
    #[arg(
        long,
        value_name = "ARM",
        help = "Show an earlier comparison with this second arm. Left out, it is the one set now, or else the one a unit was last picked for"
    )]
    second: Option<String>,
}

#[derive(Debug, Serialize)]
struct Side {
    arm: String,
    units: usize,
    finished: usize,
    landed: usize,
    landed_without_being_sent_back: usize,
    stuck: usize,
    sessions_per_landed_change: Option<f64>,
    input_tokens_per_landed_change: Option<f64>,
    cached_input_tokens_per_landed_change: Option<f64>,
    output_tokens_per_landed_change: Option<f64>,
    sessions_with_unknown_usage: u64,
    check_hours_per_landed_change: Option<f64>,
    median_first_take_to_landing_ms: Option<i64>,
    reverted: Option<usize>,
    fixed_later: usize,
}

#[derive(Debug, Serialize)]
struct ShareNow {
    set: u8,
    now: u8,
    enough_to_tell: bool,
    finished_since_set: [usize; 2],
    rule: String,
}

#[derive(Debug, Serialize)]
struct Report {
    second: String,
    share: ShareNow,
    sides: [Side; 2],
    reverts_unread: Option<String>,
}

#[derive(Debug, Default)]
struct Spent {
    usage: HashMap<UnitId, Usage>,
    check_hours: HashMap<UnitId, f64>,
}

#[derive(Debug)]
struct AfterLanding {
    reverted: Result<BTreeSet<UnitId>, String>,
    fixed_later: BTreeSet<UnitId>,
}

pub fn run(asked: Compare, hand: &Hand<'_>) -> Result<()> {
    let state_dir = hand.state_dir();
    let read = with_journal(state_dir, |conn| {
        let worked = journal::worked(conn)?;
        let Some(set) = asked.compared(&worked)? else {
            return Ok(None);
        };
        let after = AfterLanding::read(conn, hand.root()?, &worked)?;
        Ok(Some((
            set,
            after,
            check_hours_of_units(conn, hand.now())?,
            worked,
        )))
    })?;
    let Some((set, after, check_hours, worked)) = read else {
        return hand.show(
            &format!(
                "no unit was picked for a second arm, and {NAME} is not set: every issue is worked under {CURRENT}. arm compare --help says how to start"
            ),
            &json!(null),
        );
    };
    let spent = Spent {
        usage: usage(state_dir)?,
        check_hours,
    };
    let report = Report::of(&set, &worked, &spent, &after);
    hand.show(&report.human(), &serde_json::to_value(&report)?)
}

impl Compare {
    fn compared(self, worked: &[Worked]) -> Result<Option<SecondArm>> {
        let last_picked = |second: Option<&str>| {
            worked
                .iter()
                .rev()
                .map(|unit| &unit.picked)
                .find(|picked| second.is_none_or(|second| picked.second == second))
                .map(|picked| SecondArm {
                    name: picked.second.clone(),
                    share: picked.share_set,
                })
        };
        if let Some(second) = &self.second {
            return last_picked(Some(second))
                .with_context(|| format!("no unit was picked for a second arm {second:?}"))
                .map(Some);
        }
        let set_now = SecondArm::from_env().map_err(wf::anyhow::Error::msg)?;
        Ok(set_now.or_else(|| last_picked(None)))
    }
}

fn usage(state_dir: &Path) -> Result<HashMap<UnitId, Usage>> {
    Ok(cost::units(state_dir, None)?
        .each()
        .map(|unit| (unit.unit, unit.figures.total))
        .collect())
}

impl AfterLanding {
    fn read(conn: &rusqlite::Connection, root: &Path, worked: &[Worked]) -> Result<AfterLanding> {
        let undone = after_landing::undone(conn)?;
        Ok(AfterLanding {
            reverted: after_landing::reverted(root, worked)
                .map(|reverted| reverted.union(&undone).copied().collect())
                .map_err(|error| format!("{error:#}")),
            fixed_later: after_landing::fixed_later(conn, worked)?,
        })
    }
}

impl Side {
    fn of(arm: &str, units: &[&Worked], spent: &Spent, after: &AfterLanding) -> Side {
        let count = |counts: &dyn Fn(&Worked) -> bool| units.iter().filter(|it| counts(it)).count();
        let landed = count(&|unit| unit.landed_at().is_some());
        let mut usage = Usage::default();
        let mut check_hours = 0.0;
        for unit in units.iter().filter(|unit| unit.finished.is_some()) {
            usage += spent.usage.get(&unit.unit).copied().unwrap_or_default();
            check_hours += spent
                .check_hours
                .get(&unit.unit)
                .copied()
                .unwrap_or_default();
        }
        let each = |total: f64| (landed > 0).then_some(total / landed as f64);
        let tokens = |known: Option<u64>| known.and_then(|tokens| each(tokens as f64));
        let took: Vec<SignedDuration> = units
            .iter()
            .filter_map(|unit| unit.landed_at().zip(unit.first_taken_at))
            .map(|(landed, taken)| SignedDuration::from_millis(landed - taken))
            .collect();
        Side {
            arm: arm.to_owned(),
            units: units.len(),
            finished: count(&|unit| unit.finished.is_some()),
            landed,
            landed_without_being_sent_back: count(&Worked::is_clean),
            stuck: count(&|unit| matches!(unit.finished, Some(Finished::Stuck { .. }))),
            sessions_per_landed_change: each(usage.sessions as f64),
            input_tokens_per_landed_change: tokens(usage.input_tokens),
            cached_input_tokens_per_landed_change: tokens(usage.cached_input_tokens),
            output_tokens_per_landed_change: tokens(usage.output_tokens),
            sessions_with_unknown_usage: usage.usage_unknown,
            check_hours_per_landed_change: each(check_hours),
            median_first_take_to_landing_ms: median(&took)
                .map(|took| i64::try_from(took.as_millis()).unwrap_or(i64::MAX)),
            reverted: after
                .reverted
                .as_ref()
                .ok()
                .map(|reverted| count(&|unit| reverted.contains(&unit.unit))),
            fixed_later: count(&|unit| after.fixed_later.contains(&unit.unit)),
        }
    }
}

impl ShareNow {
    fn of(set: &SecondArm, worked: &[Worked]) -> ShareNow {
        let records = journal::records_since_set(worked, set);
        let Records { current, second } = records;
        let Share {
            percent,
            enough_to_tell,
        } = share::now(set.share, records);
        ShareNow {
            set: set.share,
            now: percent,
            enough_to_tell,
            finished_since_set: [current, second].map(|Record { finished, .. }| finished),
            rule: share::rule(),
        }
    }

    fn human(&self, second: &str) -> String {
        let ShareNow {
            set,
            now,
            enough_to_tell,
            finished_since_set: [current, under_second],
            rule,
        } = self;
        let says = if *enough_to_tell {
            format!("{second} works {now}% of the issues now, and {set}% was set.")
        } else {
            format!(
                "Too few units to tell: since the share was last set, {current} finished under {CURRENT} and {under_second} under {second}, and the rule needs {ENOUGH} of each. The share stays at the {set}% that was set."
            )
        };
        format!("{says}\n{rule}")
    }
}

impl Report {
    fn of(set: &SecondArm, worked: &[Worked], spent: &Spent, after: &AfterLanding) -> Report {
        let side = |arm: &str| {
            let units: Vec<&Worked> = worked
                .iter()
                .filter(|unit| unit.picked.second == set.name && unit.picked.arm == arm)
                .collect();
            Side::of(arm, &units, spent, after)
        };
        Report {
            second: set.name.clone(),
            share: ShareNow::of(set, worked),
            sides: [side(CURRENT), side(&set.name)],
            reverts_unread: after.reverted.as_ref().err().cloned(),
        }
    }

    fn human(&self) -> String {
        let number = |value: Option<f64>, digits: usize| {
            value.map_or_else(|| String::from("-"), |value| format!("{value:.digits$}"))
        };
        let tokens = |side: &Side, value: Option<f64>| match value {
            Some(_) if side.sessions_with_unknown_usage > 0 => {
                format!("at least {}", number(value, 0))
            }
            value => number(value, 0),
        };
        let row = |name: &str, cell: &dyn Fn(&Side) -> String| {
            let [current, second] = &self.sides;
            [name.to_owned(), cell(current), cell(second)]
        };
        let rows = [
            row("", &|side| side.arm.clone()),
            row("Units", &|side| side.units.to_string()),
            row("Finished", &|side| side.finished.to_string()),
            row("Landed", &|side| side.landed.to_string()),
            row("Landed without being sent back", &|side| {
                side.landed_without_being_sent_back.to_string()
            }),
            row("Stuck", &|side| side.stuck.to_string()),
            row("Sessions for each landed change", &|side| {
                number(side.sessions_per_landed_change, 1)
            }),
            row("Tokens in for each landed change", &|side| {
                tokens(side, side.input_tokens_per_landed_change)
            }),
            row("Tokens cached for each landed change", &|side| {
                tokens(side, side.cached_input_tokens_per_landed_change)
            }),
            row("Tokens out for each landed change", &|side| {
                tokens(side, side.output_tokens_per_landed_change)
            }),
            row("Check hours for each landed change", &|side| {
                number(side.check_hours_per_landed_change, 2)
            }),
            row("Median time from first take to landing", &|side| {
                side.median_first_take_to_landing_ms.map_or_else(
                    || String::from("-"),
                    |ms| in_words(SignedDuration::from_millis(ms)),
                )
            }),
            row("Reverted", &|side| {
                side.reverted
                    .map_or_else(|| String::from("unknown"), |count| count.to_string())
            }),
            row("Fixed later", &|side| side.fixed_later.to_string()),
        ];
        let mut parts = vec![wf::table(&rows), self.share.human(&self.second)];
        parts.extend(
            self.reverts_unread
                .as_ref()
                .map(|why| format!("The reverts on the branch could not be read: {why}")),
        );
        parts.join("\n\n")
    }
}

#[cfg(test)]
mod tests;
