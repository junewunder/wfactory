use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use lane::{OBSERVE_STEP, SESSION_STEP, STACK_GATE_TAG, STACK_LANDER_STATUS};
use mining::{JobRun, Work};
use rusqlite::{Connection, named_params};
use serde::Serialize;
use store::Store;
use tracker::{PULL_REQUEST_LANDED_STEP, PULL_REQUEST_STEP};
use wf::anyhow::{Context, Result};
use wf::clap::{Arg, ArgMatches, Command};
use wf::{Factory, Hand, SignedDuration, Timestamp, UnitId};

use crate::chosen_tests::{CheckedBy, Chosen, OBSERVED, SETTING};
use crate::gate_time::{in_words, median};
use crate::issue_work::ASSIGNMENT;
use crate::second_arm::units_picked_for;

pub const FINDINGS_STEP: &str = "pull_request_findings";
const FAILED_TEST: &str = "failed test: ";
const REFUSED: &str = "refused: ";
const LISTS_WHAT_FAILED: &str = " failed:";
const GATE_SAYS: &str = "Error: ";
const THE_TESTS_STEP: &str = "tests: ";
const NANOS_IN_AN_HOUR: f64 = 3.6e12;

pub fn register(factory: Factory) -> Factory {
    factory.command(
        Command::new("handed-over")
            .about("Compare the units handed over after the tests their session chose with those that ran the whole check first")
            .arg(
                Arg::new("since")
                    .long("since")
                    .value_name("DURATION")
                    .value_parser(wf::parse_report_window)
                    .help("Only what landed, was sent back or ended this recently, such as 24h or 7d"),
            )
            .after_help(format!("{SETTING} says which units are handed over after chosen tests: off, half or all. Run it on the machine that keeps the stack lander, or the merge checks are missing.\n\nCOMMIT TO LANDING is the median time from the end of the last session that handed work in to the landing. SENT BACK counts the times the merge check sent a pull request back to its unit, landed since or not. LEFT OUT is how many of those failed a test its session had not chosen, for each landed change. A test executable that crashed counts like a failed test, and a doc test always counts, because no session can choose one. A merge check that named nothing that failed, such as one stopped at its time limit, counts under SENT BACK only. The hours are processor time for each landed change: UNIT HOURS of the checks and jobs of every unit on that side, MERGE HOURS of the merge checks, each split evenly over the pull requests in it.\n\nA merge check of the branch alone, or of pull requests no unit here opened, is counted on neither side. Neither is a unit whose arm was picked for arm compare: the arm changes these figures too, so no unit is part of both comparisons. With {SETTING}=half, arm compare takes one unit in four while a second arm is set, and the other three are compared here.")),
        run,
    )
}

fn run(matches: &ArgMatches, hand: &mut Hand<'_>) -> Result<()> {
    let since = matches
        .get_one::<SignedDuration>("since")
        .map(|ago| {
            hand.now()
                .checked_sub(*ago)
                .with_context(|| format!("--since {ago} reaches before any time wf can name"))
        })
        .transpose()?;
    let merges = merge_checks(&wf::log_path(hand.state_dir()))?;
    let store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
    let snapshot = store.sql()?.unchecked_transaction()?;
    let report = Report::read(&snapshot, &merges, since, hand.now())?;
    drop(snapshot);
    hand.show(&report.human(), &serde_json::to_value(&report)?)
}

type MergeChecks = HashMap<String, Vec<i64>>;

fn merge_checks(log: &std::path::Path) -> Result<MergeChecks> {
    if !log.exists() {
        return Ok(MergeChecks::new());
    }
    let events = logdb::Reader::open(log, None)?.events(&logdb::Filter {
        name: Some(String::from("stack_lander.gating")),
        limit: u32::MAX,
        ..logdb::Filter::default()
    })?;
    events
        .iter()
        .filter_map(|event| {
            Some((
                event.fields["commit"].as_str()?,
                event.fields["pull_requests"].as_str()?,
            ))
        })
        .map(|(commit, numbers)| {
            let numbers = serde_json::from_str(numbers)
                .with_context(|| format!("the log names the pull requests {numbers:?}"))?;
            Ok((commit.to_owned(), numbers))
        })
        .collect()
}

#[derive(Debug, Default)]
struct Counted {
    landed: usize,
    commit_to_landing: Vec<SignedDuration>,
    sent_back: usize,
    sent_back_on_a_test_left_out: usize,
    unit_hours: f64,
    merge_hours: f64,
}

#[derive(Debug, Serialize)]
struct Side {
    checked_by: CheckedBy,
    landed: usize,
    median_commit_to_landing_ms: Option<i64>,
    sent_back: usize,
    sent_back_on_a_test_left_out: usize,
    left_out_per_landed_change: Option<f64>,
    unit_hours_per_landed_change: Option<f64>,
    merge_hours_per_landed_change: Option<f64>,
}

#[derive(Debug, Serialize)]
struct Report {
    since: Option<Timestamp>,
    sides: Vec<Side>,
    landed_for_arm_compare: usize,
    merge_hours_on_neither_side: f64,
}

struct Step {
    unit: UnitId,
    ended_at: i64,
    kind: String,
    result: wf::Value,
}

fn steps(conn: &Connection) -> Result<Vec<Step>> {
    let mut query = conn.prepare(
        "SELECT unit, ended_at, kind,
                CASE kind WHEN :session THEN json_object('said', json_extract(result, '$.said')) ELSE result END
         FROM effect
         WHERE result IS NOT NULL
           AND (kind IN (:session, :landed, :opened, :findings)
                OR (kind = 'gather' AND json_extract(input, '$.name') = :assignment)
                OR (kind = :observe AND json_extract(input, '$.name') = :chosen))
         ORDER BY id",
    )?;
    let mut rows = query.query(named_params! {
        ":session": SESSION_STEP,
        ":landed": PULL_REQUEST_LANDED_STEP,
        ":opened": PULL_REQUEST_STEP,
        ":findings": FINDINGS_STEP,
        ":assignment": ASSIGNMENT,
        ":observe": OBSERVE_STEP,
        ":chosen": OBSERVED,
    })?;
    let mut steps = Vec::new();
    while let Some(row) = rows.next()? {
        steps.push(Step {
            unit: UnitId(row.get(0)?),
            ended_at: row.get(1)?,
            kind: row.get(2)?,
            result: serde_json::from_str(row.get_ref(3)?.as_str()?)?,
        });
    }
    Ok(steps)
}

#[derive(Default)]
struct UnitSoFar {
    checked_by: CheckedBy,
    handed_in_at: Option<i64>,
    chosen: BTreeSet<String>,
    landed: bool,
}

fn way_in(assignment: &wf::Value) -> CheckedBy {
    assignment["content"]
        .as_str()
        .and_then(|content| serde_json::from_str::<wf::Value>(content).ok())
        .and_then(|content| serde_json::from_value(content["checkedBy"].clone()).ok())
        .unwrap_or_default()
}

#[derive(Debug, PartialEq, Eq)]
enum FailedIn<'a> {
    File(&'a str),
    ADocTest,
}

impl FailedIn<'_> {
    fn was_left_out_of(&self, chosen: &BTreeSet<String>) -> bool {
        match self {
            FailedIn::File(file) => !chosen.contains(*file),
            FailedIn::ADocTest => true,
        }
    }
}

fn count_of_the_list(line: &str) -> Option<usize> {
    line.strip_prefix(GATE_SAYS)
        .unwrap_or(line)
        .strip_prefix(THE_TESTS_STEP)?
        .strip_suffix(LISTS_WHAT_FAILED)?
        .parse()
        .ok()
}

fn failed_in(findings: &str) -> Vec<FailedIn<'_>> {
    let lines: Vec<&str> = findings.lines().collect();
    let listed = lines
        .iter()
        .enumerate()
        .rev()
        .find_map(|(at, line)| Some((at, count_of_the_list(line)?)));
    let whole_or_what_a_cut_left: Vec<&str> = match listed {
        Some((at, count)) => lines.into_iter().skip(at + 1).take(count).collect(),
        None => lines
            .into_iter()
            .filter(|line| line.starts_with(FAILED_TEST))
            .collect(),
    };
    whole_or_what_a_cut_left
        .into_iter()
        .map(|line| {
            [FAILED_TEST, REFUSED]
                .iter()
                .find_map(|tag| line.strip_prefix(tag))
                .unwrap_or(line)
                .split_once(": ")
                .map_or(FailedIn::ADocTest, |(file, _)| FailedIn::File(file))
        })
        .collect()
}

struct Sides {
    counted: BTreeMap<CheckedBy, Counted>,
    of_unit: HashMap<UnitId, CheckedBy>,
    of_pull_request: HashMap<i64, CheckedBy>,
    landed_for_arm_compare: HashSet<UnitId>,
}

impl Sides {
    fn read(conn: &Connection, since_ms: i64) -> Result<Sides> {
        let mut units: HashMap<UnitId, UnitSoFar> = HashMap::new();
        let mut opened: HashMap<i64, UnitId> = HashMap::new();
        let mut counted = BTreeMap::from([
            (CheckedBy::WholeCheck, Counted::default()),
            (CheckedBy::ChosenTests, Counted::default()),
        ]);
        let picked_for_arm_compare = units_picked_for(conn)?;
        let mut landed_for_arm_compare = HashSet::new();
        for step in steps(conn)? {
            let recent = step.ended_at >= since_ms;
            if picked_for_arm_compare.contains(&step.unit) {
                if recent && step.kind == PULL_REQUEST_LANDED_STEP {
                    landed_for_arm_compare.insert(step.unit);
                }
                continue;
            }
            let unit = units.entry(step.unit).or_default();
            match step.kind.as_str() {
                "gather" => unit.checked_by = way_in(&step.result),
                SESSION_STEP if step.result["said"] == "done" => {
                    unit.handed_in_at = Some(step.ended_at);
                }
                OBSERVE_STEP => {
                    let chosen: Option<Chosen> =
                        serde_json::from_value(step.result["value"].clone())?;
                    unit.chosen = chosen
                        .into_iter()
                        .flat_map(|chosen| chosen.targets)
                        .map(|target| target.file)
                        .collect();
                }
                PULL_REQUEST_STEP => {
                    if let Some(number) = step.result["number"].as_i64() {
                        opened.insert(number, step.unit);
                    }
                }
                FINDINGS_STEP if recent => {
                    let found = step.result.as_str().unwrap_or_default();
                    if !found.contains(&format!("### The check {STACK_LANDER_STATUS} failed")) {
                        continue;
                    }
                    let side = counted.entry(unit.checked_by).or_default();
                    side.sent_back += 1;
                    let left_out = unit.checked_by == CheckedBy::ChosenTests
                        && failed_in(found)
                            .iter()
                            .any(|failed| failed.was_left_out_of(&unit.chosen));
                    side.sent_back_on_a_test_left_out += usize::from(left_out);
                }
                PULL_REQUEST_LANDED_STEP if !unit.landed => {
                    unit.landed = true;
                    if recent {
                        let side = counted.entry(unit.checked_by).or_default();
                        side.landed += 1;
                        side.commit_to_landing.extend(
                            unit.handed_in_at
                                .map(|at| SignedDuration::from_millis(step.ended_at - at)),
                        );
                    }
                }
                _ => {}
            }
        }
        let of_unit: HashMap<UnitId, CheckedBy> = units
            .into_iter()
            .map(|(unit, so_far)| (unit, so_far.checked_by))
            .collect();
        Ok(Sides {
            counted,
            of_pull_request: opened
                .into_iter()
                .filter_map(|(number, unit)| Some((number, *of_unit.get(&unit)?)))
                .collect(),
            of_unit,
            landed_for_arm_compare,
        })
    }

    fn add_unit_hours(&mut self, unit: UnitId, hours: f64) {
        if let Some(by) = self.of_unit.get(&unit) {
            self.counted.entry(*by).or_default().unit_hours += hours;
        }
    }

    fn add_merge_hours(&mut self, pull_requests: &[i64], hours: f64) -> f64 {
        let each = hours / pull_requests.len().max(1) as f64;
        let mut left = hours;
        for number in pull_requests {
            if let Some(by) = self.of_pull_request.get(number) {
                self.counted.entry(*by).or_default().merge_hours += each;
                left -= each;
            }
        }
        left.max(0.0)
    }
}

fn hours_of_ended_jobs(conn: &Connection) -> Result<HashMap<i64, (Option<String>, f64)>> {
    let mut query = conn.prepare(
        "SELECT id, tag, json_extract(ending, '$.cpu_ns') FROM job
         WHERE ending IS NOT NULL AND json_extract(ending, '$.cpu_ns') IS NOT NULL",
    )?;
    let jobs = query
        .query_map([], |row| {
            let nanos: i64 = row.get(2)?;
            Ok((row.get(0)?, (row.get(1)?, nanos as f64 / NANOS_IN_AN_HOUR)))
        })?
        .collect::<Result<_, _>>()?;
    Ok(jobs)
}

fn unit_checked_by(run: &JobRun) -> Option<UnitId> {
    match run.work {
        Work::GateCheck(_) | Work::SessionCheck(_) | Work::SessionJob(_) => run.unit,
        _ => None,
    }
}

pub fn check_hours_of_units(conn: &Connection, now: Timestamp) -> Result<HashMap<UnitId, f64>> {
    let hours = hours_of_ended_jobs(conn)?;
    let mut of_units = HashMap::new();
    for run in mining::job_runs(conn, None, now)? {
        if let Some(unit) = unit_checked_by(&run)
            && let Some((_, hours)) = hours.get(&run.job.0)
        {
            *of_units.entry(unit).or_default() += hours;
        }
    }
    Ok(of_units)
}

fn commit_checked(tag: &str) -> Option<&str> {
    let (lander_and_commit, _) = tag.strip_prefix(STACK_GATE_TAG)?.rsplit_once(':')?;
    lander_and_commit.rsplit(':').next()
}

impl Report {
    fn read(
        conn: &Connection,
        merges: &MergeChecks,
        since: Option<Timestamp>,
        now: Timestamp,
    ) -> Result<Report> {
        let mut sides = Sides::read(conn, since.map_or(i64::MIN, Timestamp::as_millisecond))?;
        let hours = hours_of_ended_jobs(conn)?;
        let mut merge_hours_on_neither_side = 0.0;
        for run in mining::job_runs(conn, since, now)? {
            let Some((tag, hours)) = hours.get(&run.job.0) else {
                continue;
            };
            match unit_checked_by(&run) {
                Some(unit) => sides.add_unit_hours(unit, *hours),
                None => {
                    if let Some(commit) = tag.as_deref().and_then(commit_checked) {
                        let on = merges.get(commit).map_or(&[][..], Vec::as_slice);
                        merge_hours_on_neither_side += sides.add_merge_hours(on, *hours);
                    }
                }
            }
        }
        Ok(Report {
            since,
            landed_for_arm_compare: sides.landed_for_arm_compare.len(),
            sides: sides
                .counted
                .into_iter()
                .map(|(by, counted)| Side::of(by, &counted))
                .collect(),
            merge_hours_on_neither_side,
        })
    }

    fn human(&self) -> String {
        let mut rows = vec![
            [
                "CHECKED BY",
                "LANDED",
                "COMMIT TO LANDING",
                "SENT BACK",
                "LEFT OUT",
                "UNIT HOURS",
                "MERGE HOURS",
            ]
            .map(String::from),
        ];
        rows.extend(self.sides.iter().map(Side::cells));
        let left_out = match self.landed_for_arm_compare {
            0 => String::new(),
            landed => format!(
                "\nLanded under an arm picked for arm compare, and on neither side: {landed}"
            ),
        };
        format!(
            "{}\nMerge checks on neither side took {:.2} processor hours{left_out}",
            wf::table(&rows),
            self.merge_hours_on_neither_side
        )
    }
}

impl Side {
    fn of(checked_by: CheckedBy, counted: &Counted) -> Side {
        let per_landed = |total: f64| (counted.landed > 0).then_some(total / counted.landed as f64);
        Side {
            checked_by,
            landed: counted.landed,
            median_commit_to_landing_ms: median(&counted.commit_to_landing)
                .map(|took| i64::try_from(took.as_millis()).unwrap_or(i64::MAX)),
            sent_back: counted.sent_back,
            sent_back_on_a_test_left_out: counted.sent_back_on_a_test_left_out,
            left_out_per_landed_change: per_landed(counted.sent_back_on_a_test_left_out as f64),
            unit_hours_per_landed_change: per_landed(counted.unit_hours),
            merge_hours_per_landed_change: per_landed(counted.merge_hours),
        }
    }

    fn cells(&self) -> [String; 7] {
        let each = |value: Option<f64>| {
            value.map_or_else(|| String::from("-"), |value| format!("{value:.2}"))
        };
        [
            match self.checked_by {
                CheckedBy::WholeCheck => "the whole check",
                CheckedBy::ChosenTests => "chosen tests",
            }
            .to_owned(),
            self.landed.to_string(),
            self.median_commit_to_landing_ms.map_or_else(
                || String::from("-"),
                |ms| in_words(SignedDuration::from_millis(ms)),
            ),
            self.sent_back.to_string(),
            each(self.left_out_per_landed_change),
            each(self.unit_hours_per_landed_change),
            each(self.merge_hours_per_landed_change),
        ]
    }
}

#[cfg(test)]
mod tests;
