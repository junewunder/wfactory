use std::path::{Path, PathBuf};

use experiments::Record;
use machines::unit::State;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use tracker::{LandedUnit, RunId, Runs};
use wf::anyhow::{self, Context};
use wf::{Holds, Timestamp};

use crate::free_text::{FreeText, Places};
use crate::grouped::{Goal, Goals};
use crate::listing::{Listing, read_if_kept, write_whole};
use crate::names::{Name, Names, issue_id};
use crate::owner_needs::{Asking, NeedsTheOwner, with_those_that_filed_it, worked_by};
use crate::progress::{Fact, Furthest, InTheRun, Sources, furthest};
use crate::records::Records;
use crate::work::opened;

pub const RUN_SUMMARIES_DIR: &str = "run-summaries";
const NO_COMMIT: &str = "the store has no landed commit for it";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunSummary {
    pub run: RunId,
    pub started_at: Timestamp,
    pub written_at: Timestamp,
    pub needs_the_owner: NeedsTheOwner,
    pub landed: Vec<LandedForGoal>,
    pub goals_unknown: Option<FreeText>,
    pub still_open: StillOpen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandedForGoal {
    pub goal: Option<Name>,
    pub issues: Vec<LandedInRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandedInRun {
    #[serde(flatten)]
    pub name: Name,
    pub state: Furthest,
    pub cannot_tell: Option<FreeText>,
    pub commit: Option<String>,
    pub landed_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StillOpen {
    pub queued: usize,
    pub waiting: usize,
}

struct Landings<'a> {
    conn: &'a Connection,
    goals: &'a Goals,
    names: &'a Names<'a>,
    sources: &'a Sources<'a>,
    places: &'a Places,
}

impl<'a> Landings<'a> {
    fn place(&self, unit: &LandedUnit) -> Result<(Option<&'a Goal>, Name), tracker::Error> {
        if let Some((goal, issue)) = worked_by(self.goals, unit.unit) {
            let name = self.names.name(
                issue.title.as_ref().map(FreeText::as_str),
                issue_id(issue.number),
            );
            return Ok((Some(goal), name));
        }
        let filed_for = with_those_that_filed_it(self.conn, unit.unit)?
            .into_iter()
            .find_map(|unit| worked_by(self.goals, unit))
            .map(|(goal, _)| goal);
        Ok((filed_for, self.names.unit(unit.unit, &unit.title)))
    }

    fn judge(&self, name: Name, unit: LandedUnit) -> LandedInRun {
        let (landed, active) = match &unit.commit {
            Some(commit) => ((self.sources.landed)(commit), (self.sources.active)(commit)),
            None => (
                Fact::None,
                Holds::CannotTell {
                    why: NO_COMMIT.to_owned(),
                },
            ),
        };
        let landed = landed.map(|landed| landed, |why| FreeText::of(&why, self.places));
        let active = InTheRun::told(active, self.places);
        let state = furthest(&Fact::None, &landed, Some(&active));
        let cannot_tell = match (&active, landed.why_unknown()) {
            (InTheRun::Held, _) | (InTheRun::NotHeld, None) => None,
            (InTheRun::CannotTell { why }, _) => Some(format!("whether the run had it: {why}")),
            (InTheRun::NotHeld, Some(why)) => {
                Some(format!("whether it is on the default branch: {why}"))
            }
        };
        LandedInRun {
            name,
            state,
            cannot_tell: cannot_tell.map(|why| self.names.prose(&why)),
            commit: unit.commit,
            landed_at: unit.at,
        }
    }

    fn by_goal(&self, units: Vec<LandedUnit>) -> Result<Vec<LandedForGoal>, tracker::Error> {
        let mut placed: Vec<(Option<&Goal>, LandedInRun)> = Vec::new();
        for unit in units {
            let (goal, name) = self.place(&unit)?;
            let landed = self.judge(name, unit);
            match placed
                .iter_mut()
                .find(|(_, before)| before.name == landed.name)
            {
                Some((_, before)) => *before = landed,
                None => placed.push((goal, landed)),
            }
        }
        let goals = self.goals.goals.iter().map(Some).chain([None]);
        Ok(goals
            .map(|goal| LandedForGoal {
                goal: goal.map(|goal| {
                    self.names
                        .name(goal.title.as_ref().map(FreeText::as_str), goal.reference())
                }),
                issues: placed
                    .iter()
                    .filter(|(of, _)| of.map(|of| &of.url) == goal.map(|goal| &goal.url))
                    .map(|(_, landed)| landed.clone())
                    .collect(),
            })
            .filter(|group| !group.issues.is_empty())
            .collect())
    }
}

pub fn summarize_run(
    state_dir: &Path,
    factory: &str,
    places: &Places,
    listing: Result<Listing, String>,
    sources: &Sources<'_>,
    experiments: &[Record],
    now: Timestamp,
) -> anyhow::Result<RunSummary> {
    let (listing, goals_unknown) = match listing {
        Ok(listing) => (listing, None),
        Err(why) => (
            Listing {
                read_at: now,
                repo: String::new(),
                limit: 0,
                issues: Vec::new(),
            },
            Some(FreeText::of(&why, places)),
        ),
    };
    let Records {
        store,
        units,
        questions,
        names,
        goals,
        ..
    } = Records::read(opened(state_dir)?, &listing, experiments, places)?;
    let conn = store.sql()?;
    let run = tracker::open_run_in(conn)?.context("no run is open to write a summary of")?;
    let landings = Landings {
        conn,
        goals: &goals,
        names: &names,
        sources,
        places,
    };
    let asking = Asking {
        conn,
        factory,
        chosen_from: "goals run-summary",
        goals: &goals,
        names: &names,
    };
    let count = |state| units.iter().filter(|unit| unit.state == state).count();
    Ok(RunSummary {
        run: run.id,
        started_at: run.started_at,
        written_at: now,
        needs_the_owner: asking.read(&questions)?,
        landed: landings.by_goal(tracker::landed_since(conn, run.started_at)?)?,
        goals_unknown,
        still_open: StillOpen {
            queued: count(State::Queued),
            waiting: count(State::Waiting),
        },
    })
}

fn path_of(state_dir: &Path, run: RunId) -> PathBuf {
    state_dir
        .join(RUN_SUMMARIES_DIR)
        .join(format!("{run}.json"))
}

fn kept(state_dir: &Path, run: RunId) -> anyhow::Result<RunSummary> {
    let path = path_of(state_dir, run);
    let text = read_if_kept(&path)?.with_context(|| {
        format!(
            "run {run} ended without a summary: the factory it ran wrote none, or could not, which its log tells as keeper.on_down_failed. For another run, give --run"
        )
    })?;
    serde_json::from_slice(&text)
        .with_context(|| format!("cannot read the summary of run {run} in {}", path.display()))
}

pub fn last_run_summary(state_dir: &Path) -> anyhow::Result<Option<RunSummary>> {
    tracker::last_ended_run(opened(state_dir)?.sql()?)?
        .map(|run| kept(state_dir, run))
        .transpose()
}

pub fn run_summary(state_dir: &Path, run: RunId) -> anyhow::Result<RunSummary> {
    let found = Runs::new(&mut opened(state_dir)?).get(run)?;
    if found.ended_at.is_none() {
        anyhow::bail!("run {run} is still open: its summary is written when it ends");
    }
    kept(state_dir, run)
}

impl LandedInRun {
    fn words(&self) -> String {
        let state = match (&self.cannot_tell, self.state) {
            (Some(what), _) => format!("landed, cannot tell {}", what.brief()),
            (None, Furthest::Active) => String::from("active, the run had it"),
            (None, _) => String::from("landed, the run did not have it"),
        };
        format!("- {}: {state}", self.name)
    }
}

impl LandedForGoal {
    fn lines(&self, goals_known: bool) -> Vec<String> {
        let heading = match &self.goal {
            Some(goal) => Some(goal.to_string()),
            None => goals_known.then(|| String::from("For no goal in the issue list")),
        };
        let landed = self.issues.iter().map(LandedInRun::words);
        [String::new()]
            .into_iter()
            .chain(heading)
            .chain(landed)
            .collect()
    }
}

impl RunSummary {
    pub fn keep(&self, state_dir: &Path) -> anyhow::Result<()> {
        let path = path_of(state_dir, self.run);
        std::fs::create_dir_all(state_dir.join(RUN_SUMMARIES_DIR))
            .and_then(|()| write_whole(&path, &serde_json::to_string(self)?))
            .with_context(|| {
                format!(
                    "cannot keep the summary of run {} in {}",
                    self.run,
                    path.display()
                )
            })?;
        tracing::info!(
            name: "goals.run_summarized",
            run = self.run.0,
            landed = self.landed_count(),
            stuck = self.needs_the_owner.stuck.len(),
            questions = self.needs_the_owner.questions.len(),
            queued = self.still_open.queued,
            waiting = self.still_open.waiting,
            path = %path.display(),
            "goals.run_summarized"
        );
        Ok(())
    }

    fn landed_count(&self) -> usize {
        self.landed.iter().map(|group| group.issues.len()).sum()
    }

    pub fn human(&self) -> String {
        let mut lines = vec![
            format!(
                "Run {}, from {} to {}, as things stood when it ended",
                self.run, self.started_at, self.written_at
            ),
            String::new(),
        ];
        lines.extend(self.needs_the_owner.lines());
        lines.push(String::new());
        lines.push(match self.landed_count() {
            0 => String::from("Nothing landed during the run"),
            landed => format!("Landed during the run: {landed}"),
        });
        lines.extend(
            self.goals_unknown
                .iter()
                .map(|why| format!("Not grouped by goal: {why}")),
        );
        lines.extend(
            self.landed
                .iter()
                .flat_map(|group| group.lines(self.goals_unknown.is_none())),
        );
        lines.push(String::new());
        lines.push(format!(
            "Units still queued: {}, still waiting: {}",
            self.still_open.queued, self.still_open.waiting
        ));
        lines.join("\n")
    }
}
