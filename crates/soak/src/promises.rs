use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;
use machines::unit::State;
use machines::{Machine, experiment};
use rusqlite::{Connection, OpenFlags};

const STATE: &str = "state.db";
const LOG: &str = "log.db";

pub fn breaches(state_dir: &Path) -> anyhow::Result<Vec<String>> {
    let state = open(&state_dir.join(STATE))?;
    let log = open(&state_dir.join(LOG))?;
    let titles = Titles::read(&state)?;
    let jobs = attempt_jobs(&state)?;
    let mut found = broken_histories(&histories(&state)?, &titles)?;
    found.extend(overlapping_attempts(&jobs, &titles)?);
    found.extend(unmatched(
        &recorded(&state)?,
        &recorded(&log)?,
        &jobs,
        &titles,
    ));
    Ok(found)
}

fn open(path: &Path) -> anyhow::Result<Connection> {
    let open = || {
        let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_handler(Some(os::retry_while_busy))?;
        Ok::<_, rusqlite::Error>(conn)
    };
    open().with_context(|| format!("cannot read the record of the run at {}", path.display()))
}

struct Titles(BTreeMap<i64, String>);

impl Titles {
    fn read(state: &Connection) -> anyhow::Result<Titles> {
        Ok(Titles(
            state
                .prepare("SELECT id, title FROM unit")?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<_, _>>()?,
        ))
    }

    fn name(&self, unit: i64) -> String {
        match self.0.get(&unit) {
            Some(title) => format!("{title} (unit {unit})"),
            None => format!("a unit the store does not have (unit {unit})"),
        }
    }
}

struct Move {
    at: i64,
    from: String,
    event: String,
    to: String,
    actor: String,
    attempt: Option<u32>,
}

impl Move {
    fn attempt(&self) -> String {
        self.attempt
            .map_or_else(|| String::from("unknown"), |attempt| attempt.to_string())
    }
}

fn histories(state: &Connection) -> anyhow::Result<BTreeMap<i64, Vec<Move>>> {
    let mut histories: BTreeMap<i64, Vec<Move>> = BTreeMap::new();
    let mut statement = state.prepare(
        "SELECT subject, at, from_state, event, to_state, actor, json_extract(detail, '$.attempt')
         FROM transition WHERE machine = ?1 ORDER BY id",
    )?;
    let moves = statement.query_map([State::NAME], |row| {
        Ok((
            row.get(0)?,
            Move {
                at: row.get(1)?,
                from: row.get(2)?,
                event: row.get(3)?,
                to: row.get(4)?,
                actor: row.get(5)?,
                attempt: row.get(6)?,
            },
        ))
    })?;
    for row in moves {
        let (unit, moved) = row?;
        histories.entry(unit).or_default().push(moved);
    }
    Ok(histories)
}

fn broken_histories(
    histories: &BTreeMap<i64, Vec<Move>>,
    titles: &Titles,
) -> anyhow::Result<Vec<String>> {
    let mut found = Vec::new();
    for (unit, moves) in histories {
        found.extend(broken_history(&titles.name(*unit), moves)?);
    }
    Ok(found)
}

struct Hold<'a> {
    claim: &'a Move,
    told: bool,
    shared: bool,
}

struct Holds<'a>(Vec<Hold<'a>>);

impl<'a> Holds<'a> {
    fn begin(&mut self, claim: &'a Move) -> Option<&'a Move> {
        self.0.retain(|hold| hold.claim.actor != claim.actor);
        let shared = !self.0.is_empty();
        let still_held = self.0.iter().find(|hold| !hold.told).map(|hold| hold.claim);
        for hold in &mut self.0 {
            hold.told = true;
            hold.shared = true;
        }
        self.0.push(Hold {
            claim,
            told: still_held.is_some(),
            shared,
        });
        still_held
    }

    fn of(&self, moved: &Move) -> Option<usize> {
        let of_attempt = |hold: &Hold<'_>| hold.claim.attempt == moved.attempt;
        self.0
            .iter()
            .position(|hold| of_attempt(hold) && hold.claim.actor == moved.actor)
            .or_else(|| self.0.iter().position(of_attempt))
    }

    fn shares(&self, moved: &Move) -> bool {
        self.of(moved)
            .and_then(|at| self.0.get(at))
            .is_some_and(|hold| hold.shared)
    }

    fn end(&mut self, moved: &Move) {
        if let Some(at) = self.of(moved) {
            self.0.remove(at);
        }
    }
}

fn broken_history(unit: &str, moves: &[Move]) -> anyhow::Result<Vec<String>> {
    let claimed = State::Claimed.to_string();
    let mut found = Vec::new();
    let mut holds = Holds(Vec::new());
    let mut before: Option<&Move> = None;
    for moved in moves {
        let explained = moved.from == claimed && holds.shares(moved);
        let still_held = if moved.from != claimed && moved.to == claimed {
            holds.begin(moved)
        } else {
            None
        };
        if let Some(first) = still_held {
            found.push(format!(
                "{unit} was claimed by {} (attempt {}) at {} while {} still held it (attempt {}, claimed at {})",
                moved.actor,
                moved.attempt(),
                time(moved.at)?,
                first.actor,
                first.attempt(),
                time(first.at)?,
            ));
        } else if let Some(before) = before.filter(|before| before.to != moved.from)
            && !explained
        {
            found.push(format!(
                "{unit} went from {} to {} by {} at {}, but the transition before it, {}, left it {}",
                moved.from,
                moved.to,
                moved.event,
                time(moved.at)?,
                before.event,
                before.to,
            ));
        }
        if moved.to != claimed {
            holds.end(moved);
        }
        before = Some(moved);
    }
    Ok(found)
}

fn time(millis: i64) -> anyhow::Result<Timestamp> {
    Ok(Timestamp::from_millisecond(millis)?)
}

struct AttemptJob {
    id: i64,
    unit: i64,
    attempt: u32,
    launched_at: i64,
    ended_at: Option<i64>,
}

impl AttemptJob {
    fn launched_before_the_end_of(&self, other: &AttemptJob) -> bool {
        other.ended_at.is_none_or(|ended| self.launched_at < ended)
    }

    fn overlaps(&self, other: &AttemptJob) -> bool {
        self.launched_before_the_end_of(other) && other.launched_before_the_end_of(self)
    }

    fn span(&self) -> anyhow::Result<String> {
        let launched = time(self.launched_at)?;
        Ok(match self.ended_at {
            Some(ended) => format!("{launched} to {}", time(ended)?),
            None => format!("{launched}, with no end recorded"),
        })
    }
}

fn attempt_jobs(state: &Connection) -> anyhow::Result<Vec<AttemptJob>> {
    let mut statement = state.prepare(
        "SELECT id, tag, launched_at, ended_at FROM job WHERE tag IS NOT NULL ORDER BY id",
    )?;
    let mut rows = statement.query([])?;
    let mut jobs = Vec::new();
    while let Some(row) = rows.next()? {
        let tag: String = row.get(1)?;
        let Some((unit, attempt)) = lane::attempt_of_job(&tag) else {
            continue;
        };
        jobs.push(AttemptJob {
            id: row.get(0)?,
            unit: unit.0,
            attempt,
            launched_at: row.get(2)?,
            ended_at: row.get(3)?,
        });
    }
    Ok(jobs)
}

fn overlapping_attempts(jobs: &[AttemptJob], titles: &Titles) -> anyhow::Result<Vec<String>> {
    let mut of_unit: BTreeMap<i64, Vec<&AttemptJob>> = BTreeMap::new();
    for job in jobs {
        of_unit.entry(job.unit).or_default().push(job);
    }
    let mut pairs = BTreeMap::new();
    for (unit, jobs) in &of_unit {
        for earlier in jobs {
            for later in jobs {
                if earlier.attempt < later.attempt && earlier.overlaps(later) {
                    pairs
                        .entry((*unit, earlier.attempt, later.attempt))
                        .or_insert((*earlier, *later));
                }
            }
        }
    }
    pairs
        .into_values()
        .map(|(earlier, later)| {
            Ok(format!(
                "{} had jobs of two attempts alive at once: job {} of attempt {} ({}) and job {} of attempt {} ({})",
                titles.name(earlier.unit),
                earlier.id,
                earlier.attempt,
                earlier.span()?,
                later.id,
                later.attempt,
                later.span()?,
            ))
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Recorded {
    machine: String,
    subject: i64,
    from: String,
    event: String,
    to: String,
    actor: String,
    note: String,
    detail: String,
}

fn recorded(database: &Connection) -> anyhow::Result<BTreeMap<Recorded, usize>> {
    let mut times = BTreeMap::new();
    let mut statement = database.prepare(
        "SELECT machine, subject, from_state, event, to_state, actor, note, detail
         FROM transition WHERE machine != ?1",
    )?;
    let rows = statement.query_map([experiment::State::NAME], |row| {
        Ok(Recorded {
            machine: row.get(0)?,
            subject: row.get(1)?,
            from: row.get(2)?,
            event: row.get(3)?,
            to: row.get(4)?,
            actor: row.get(5)?,
            note: row.get(6)?,
            detail: row.get(7)?,
        })
    })?;
    for row in rows {
        *times.entry(row?).or_insert(0) += 1;
    }
    Ok(times)
}

fn unmatched(
    stored: &BTreeMap<Recorded, usize>,
    logged: &BTreeMap<Recorded, usize>,
    jobs: &[AttemptJob],
    titles: &Titles,
) -> Vec<String> {
    let times = |rows: &BTreeMap<Recorded, usize>, row| rows.get(row).copied().unwrap_or(0);
    let only_logged = logged.keys().filter(|row| !stored.contains_key(row));
    stored
        .keys()
        .chain(only_logged)
        .filter_map(|row| {
            let (in_store, in_log) = (times(stored, row), times(logged, row));
            (in_store != in_log).then(|| {
                format!(
                    "{} went from {} to {} by {} of {} {in_store} times in {STATE} and {in_log} times in {LOG}, with the detail {}",
                    subject(row, jobs, titles),
                    row.from,
                    row.to,
                    row.event,
                    row.actor,
                    row.detail,
                )
            })
        })
        .collect()
}

fn subject(row: &Recorded, jobs: &[AttemptJob], titles: &Titles) -> String {
    if row.machine == State::NAME {
        return titles.name(row.subject);
    }
    let job = jobs
        .iter()
        .find(|job| row.machine == machines::job::State::NAME && job.id == row.subject);
    match job {
        Some(job) => format!("{}: its job {}", titles.name(job.unit), job.id),
        None => format!("{} {}", row.machine, row.subject),
    }
}
