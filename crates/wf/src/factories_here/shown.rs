use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use jiff::Timestamp;
use machines::unit::State;
use serde::Serialize;
use store::{Store, Untouched};
use tracker::{Run, Runs, Tracker};

use super::{FactoriesHere, Listed, Unreadable};
use crate::checks::short;
use crate::commands::DATABASE_FILE;
use crate::disk_usage::{DiskUsage, TotalKept};
use crate::output::{Output, Render};
use crate::up::local_time;

const VERSION_LIMIT: Duration = Duration::from_secs(2);
const LOOKS: usize = 2;

#[derive(Debug, Serialize)]
struct EveryFactory {
    list: PathBuf,
    factories: Vec<Line>,
}

#[derive(Debug, Serialize)]
struct Line {
    #[serde(flatten)]
    listed: Option<Listed>,
    entry: PathBuf,
    needs_the_operator: bool,
    #[serde(flatten)]
    found: Found,
}

#[derive(Debug, Serialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
enum Found {
    Read(Box<Doing>),
    Gone { why: String },
    NewerSchema { why: String },
    NotRead { why: String },
}

#[derive(Debug, Serialize)]
struct Doing {
    run: Option<OpenRun>,
    lanes_at_work: usize,
    open_questions: usize,
    stuck: usize,
    failed_planned_commands: usize,
    queued: usize,
    disk: TotalKept,
}

#[derive(Debug, Serialize)]
struct OpenRun {
    id: tracker::RunId,
    until: Option<Timestamp>,
    lanes: usize,
    wf_revision: Option<String>,
    wf_revision_unknown: Option<String>,
    cannot_open_its_state: bool,
}

impl OpenRun {
    fn of(run: &Run, state_dir: &Path, schema: i64) -> OpenRun {
        let revision = run
            .build
            .as_ref()
            .context("its keeper has not recorded its build yet")
            .and_then(|on| crate::run_copy::revision_of(state_dir, &on.build, VERSION_LIMIT))
            .map_err(|why| on_one_line(&format!("{why:#}")));
        OpenRun {
            id: run.id,
            until: run.until,
            lanes: run.wanted_lanes().count(),
            wf_revision_unknown: revision.as_ref().err().cloned(),
            wf_revision: revision.ok(),
            cannot_open_its_state: run.stranded_below(schema).is_some(),
        }
    }

    fn says(&self) -> String {
        let until = self.until.map_or_else(
            || String::from("with no stop time"),
            |until| format!("until {}", local_time(until)),
        );
        let on = match (&self.wf_revision, &self.wf_revision_unknown) {
            (Some(revision), _) => format!("on wf {}", short(revision)),
            (None, why) => format!(
                "on a wf it cannot name ({})",
                why.as_deref().unwrap_or("no reason given")
            ),
        };
        let stranded = if self.cannot_open_its_state {
            ", which cannot open its state: run up there"
        } else {
            ""
        };
        format!("run {} open {until} {on}{stranded}", self.id)
    }
}

impl Doing {
    fn read(state_dir: &Path, now: Timestamp) -> Result<Doing, Found> {
        let not_read = |why: &dyn std::fmt::Display| Found::NotRead {
            why: on_one_line(&why.to_string()),
        };
        let scratch = tempfile::tempdir().map_err(|why| not_read(&why))?;
        let database = state_dir.join(DATABASE_FILE);
        let mut untouched = match Store::open_untouched(&database, scratch.path()) {
            Ok(untouched) => untouched,
            Err(store::Error::SchemaTooNew {
                found, supported, ..
            }) => {
                return Err(Found::NewerSchema {
                    why: format!(
                        "its state is at schema version {found}, newer than this wf reads ({supported}): its own program's status shows it"
                    ),
                });
            }
            Err(why) => return Err(not_read(&why)),
        };
        Doing::of(&mut untouched, state_dir, now).map_err(|why| not_read(&format!("{why:#}")))
    }

    fn of(
        Untouched { store, schema, .. }: &mut Untouched,
        state_dir: &Path,
        now: Timestamp,
    ) -> anyhow::Result<Doing> {
        let run = Runs::new(store).open_run()?;
        let tracker = Tracker::new(store);
        let lanes_at_work = tracker
            .held()?
            .iter()
            .filter(|unit| unit.lease_until.is_some_and(|until| until > now))
            .filter(|unit| {
                let holder = unit.holder.as_deref();
                holder.and_then(tracker::lane_of_holder).is_some()
            })
            .count();
        let queued = tracker.list(Some(State::Queued))?.len();
        let mut open_questions = 0;
        for question in tracker.questions()? {
            if question.resolution.is_none()
                && tracker::asked_of(store.sql()?, &question)?.is_none_or(|asked| asked.you)
            {
                open_questions += 1;
            }
        }
        Ok(Doing {
            run: run.map(|run| OpenRun::of(&run, state_dir, *schema)),
            lanes_at_work,
            open_questions,
            queued,
            stuck: tracker::stuck_units(store.sql()?)?.len(),
            failed_planned_commands: tracker::PlannedCommands::new(store)
                .all()?
                .iter()
                .filter(|command| command.state.needs_the_operator())
                .count(),
            disk: DiskUsage::last(state_dir, now).total(),
        })
    }

    fn needs_the_operator(&self) -> bool {
        self.open_questions + self.stuck + self.failed_planned_commands > 0
            || self
                .run
                .as_ref()
                .is_some_and(|run| run.cannot_open_its_state)
    }

    fn says(&self) -> String {
        let lanes = match &self.run {
            Some(run) => format!("{} of {} lanes at work", self.lanes_at_work, run.lanes),
            None => format!("{} at work", counted(self.lanes_at_work, "lane")),
        };
        let mut parts = vec![
            self.run
                .as_ref()
                .map_or_else(|| String::from("no run is open"), OpenRun::says),
            lanes,
            counted(self.open_questions, "open question"),
            counted(self.stuck, "stuck unit"),
            counted(self.queued, "queued unit"),
            self.disk.says(),
        ];
        if self.failed_planned_commands > 0 {
            parts.push(format!(
                "{} failed or missed",
                counted(self.failed_planned_commands, "planned command")
            ));
        }
        parts.join(", ")
    }
}

impl Found {
    fn at(listed: &Listed, now: Timestamp) -> Found {
        let state = listed.state_dir.join(DATABASE_FILE);
        let repository = listed.repository.as_deref().filter(|top| !top.is_dir());
        match (repository, state.exists()) {
            (Some(top), true) => Found::Gone {
                why: format!(
                    "its repository {} is gone, and its state is still in {}",
                    top.display(),
                    listed.state_dir.display()
                ),
            },
            (Some(_), false) => Found::Gone {
                why: String::from("its repository is gone, and its state with it"),
            },
            (None, false) => Found::Gone {
                why: format!("its state is gone from {}", listed.state_dir.display()),
            },
            (None, true) => {
                let mut found = Doing::read(&listed.state_dir, now);
                for _ in 1..LOOKS {
                    if matches!(found, Err(Found::NotRead { .. })) {
                        found = Doing::read(&listed.state_dir, now);
                    }
                }
                found.map_or_else(|other| other, |doing| Found::Read(Box::new(doing)))
            }
        }
    }

    fn comes(&self) -> u8 {
        match self {
            Found::Read(doing) if doing.needs_the_operator() => 0,
            Found::Gone { .. } | Found::NewerSchema { .. } | Found::NotRead { .. } => 1,
            Found::Read(_) => 2,
        }
    }
}

impl Line {
    fn of(entry: Result<Listed, Unreadable>, here: &FactoriesHere, now: Timestamp) -> Line {
        let (listed, entry, found) = match entry {
            Ok(listed) => {
                let found = Found::at(&listed, now);
                let entry = here.file_of(&listed.state_dir);
                (Some(listed), entry, found)
            }
            Err(Unreadable { file, why }) => (None, file, Found::NotRead { why }),
        };
        Line {
            listed,
            entry,
            needs_the_operator: found.comes() == 0,
            found,
        }
    }

    fn says(&self) -> String {
        let who = match &self.listed {
            Some(listed) => format!(
                "{} in {}",
                listed.factory.as_deref().unwrap_or("a factory"),
                listed
                    .repository
                    .as_ref()
                    .unwrap_or(&listed.state_dir)
                    .display()
            ),
            None => format!("the factory listed in {}", self.entry.display()),
        };
        let found = match &self.found {
            Found::Read(doing) => doing.says(),
            Found::Gone { why } => format!(
                "{why}. Remove {} to take it off this list",
                self.entry.display()
            ),
            Found::NewerSchema { why } | Found::NotRead { why } => format!("not read: {why}"),
        };
        let first = if self.needs_the_operator {
            "needs you: "
        } else {
            ""
        };
        format!("{first}{who}: {found}\n")
    }
}

impl Render for EveryFactory {
    fn human(&self) -> String {
        if self.factories.is_empty() {
            return format!(
                "no factory is listed in {}: one enters it when a command opens its state\n",
                self.list.display()
            );
        }
        self.factories.iter().map(Line::says).collect()
    }
}

pub(crate) fn counted(count: usize, one: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        many => format!("{many} {one}s"),
    }
}

pub(crate) fn on_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn show(now: Timestamp, out: Output) -> anyhow::Result<()> {
    let here = FactoriesHere::of_this_process().context(
        "the list of this machine's factories is under HOME, which is not set to an absolute path",
    )?;
    let mut factories: Vec<Line> = here
        .all()
        .with_context(|| format!("cannot read {}", here.dir.display()))?
        .into_iter()
        .map(|entry| Line::of(entry, &here, now))
        .collect();
    factories.sort_by_cached_key(|line| (line.found.comes(), line.says()));
    out.show(&EveryFactory {
        list: here.dir,
        factories,
    })
}
