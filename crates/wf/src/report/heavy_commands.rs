mod declared;
mod left_out;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use jiff::SignedDuration;
use jobs::bytes_in_words;
use lane::{AnswerTold, KeptCall, shell_join};
use serde::Serialize;
use store::Store;

use self::declared::{Declared, measure_with};
use self::left_out::{LEFT_OUT, without_private_words};
use super::checkout::CheckoutFolders;
use super::shell::{AsAJob, Typed, program_named, read_as_a_job, words_that_run};
use super::{BASH_TOOL, KeptFile};
use crate::first_look::WorkTree;
use crate::output::Render;

const HEAVY_FROM: SignedDuration = SignedDuration::from_secs(20);
const FEWEST_SESSIONS: usize = 3;
const LONGEST_THE_SHELL_ALLOWS: SignedDuration = SignedDuration::from_mins(10);
const SLACK_AT_THE_LIMIT: SignedDuration = SignedDuration::from_secs(5);
const OTHERS_NAMED: usize = 3;
const PLAIN_WF: &str = "wf";
const JOB: &str = "job";
const STARTS_OR_FOLLOWS_A_JOB: [&str; 3] = ["run", "start", "wait"];
const NAME_OF_A_COMMAND_WITHOUT_ONE: &str = "command";
const STILL_BEING_MADE: i64 = 0;

pub(crate) struct Offered {
    program: String,
    names: BTreeSet<String>,
    commands: Vec<OfferedCommand>,
}

struct OfferedCommand {
    forms: Vec<Vec<String>>,
    takes_more_words: bool,
}

impl Offered {
    pub(crate) fn by(program: &str) -> Offered {
        Offered {
            program: program.to_owned(),
            names: BTreeSet::new(),
            commands: Vec::new(),
        }
    }

    pub(crate) fn by_no_factory() -> Offered {
        Offered::by(PLAIN_WF)
    }

    pub(crate) fn add(&mut self, name: &str, command: &[String], takes_more_words: bool) {
        self.names.insert(name.to_owned());
        self.commands.push(OfferedCommand {
            forms: forms_of(command),
            takes_more_words,
        });
    }

    #[cfg(test)]
    pub(crate) fn leaves_out(&self, name: &str, typed: &str) -> bool {
        let top = Path::new("/");
        let is_known = matches!(read_as_a_job(typed, top, top), Typed::Runs(job) if self.has(&job));
        is_known && self.names.contains(name)
    }

    fn has(&self, job: &AsAJob) -> bool {
        let argv = job.argv();
        let is_one = |offered: &OfferedCommand| {
            offered.forms.iter().any(|form| {
                let is_as_long = argv.len() == form.len()
                    || (offered.takes_more_words && argv.len() > form.len());
                is_as_long
                    && form
                        .iter()
                        .zip(&argv)
                        .all(|(offered, typed)| is_the_word(offered, typed))
            })
        };
        self.commands.iter().any(is_one) || job.commands().iter().any(|words| self.is_run_by(words))
    }

    fn is_run_by(&self, words: &[&str]) -> bool {
        let program = words.first().map(|program| program_named(program));
        program.is_some_and(|program| program == self.program || program == PLAIN_WF)
            || words
                .windows(2)
                .any(|pair| pair[0] == JOB && STARTS_OR_FOLLOWS_A_JOB.contains(&pair[1]))
    }
}

fn is_the_word(offered: &str, typed: &str) -> bool {
    let place = [lane::PACKAGE_PLACE, lane::DIRECTORY_PLACE]
        .into_iter()
        .find_map(|place| offered.split_once(place));
    match place {
        Some((before, after)) => typed
            .strip_prefix(before)
            .is_some_and(|rest| rest.ends_with(after)),
        None => offered == typed,
    }
}

fn forms_of(command: &[String]) -> Vec<Vec<String>> {
    let top = Path::new("/");
    let mut forms = vec![command.to_vec(), words_that_run(command)];
    if let Typed::Runs(job) = read_as_a_job(&shell_join(command), top, top) {
        forms.push(job.argv());
    }
    forms.retain(|form| !form.is_empty());
    forms
}

pub(crate) struct Asked<'a> {
    pub(crate) checkout: Option<&'a Path>,
    pub(crate) offered: &'a Offered,
    pub(crate) database: &'a Path,
    pub(crate) top: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
struct Peak {
    bytes: u64,
    counts_files: bool,
}

#[derive(Debug, Serialize)]
struct Other {
    command: String,
    sessions: usize,
}

#[derive(Debug, Serialize)]
struct HeavyCommand {
    shape: String,
    command: String,
    sessions: usize,
    runs: usize,
    good_runs: usize,
    usual_ms: Option<i64>,
    longest_ms: Option<i64>,
    memory_peak: Option<Peak>,
    arguments_left_out: usize,
    others_of_this_shape: Vec<Other>,
    declare: Option<String>,
    measure_with: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct HeavyCommands {
    #[serde(skip_serializing_if = "Option::is_none")]
    checkout: Option<CheckoutFolders>,
    commands: Vec<HeavyCommand>,
    not_read_as_one_command: usize,
    peaks_not_read: Option<String>,
}

struct Run {
    session: PathBuf,
    job: AsAJob,
    good: Option<SignedDuration>,
}

enum Took {
    Good(SignedDuration),
    CutOffOrFailed,
}

fn how_long_a_heavy_call_took(call: &KeptCall) -> Option<Took> {
    let answered = call.answered?;
    let took = answered.at?.duration_since(call.at?);
    let allowed = call.limit.unwrap_or(LONGEST_THE_SHELL_ALLOWS) + SLACK_AT_THE_LIMIT;
    let is_heavy = took > HEAVY_FROM && call.call.refusals.is_empty();
    match answered.told {
        _ if !is_heavy => None,
        AnswerTold::CutOff => Some(Took::CutOffOrFailed),
        _ if took > allowed => None,
        AnswerTold::Failed => Some(Took::CutOffOrFailed),
        AnswerTold::Passed => Some(Took::Good(took)),
    }
}

struct StoodIn {
    folder: PathBuf,
    top: PathBuf,
    repository: Option<String>,
}

fn where_it_stood(cwd: &Path, file: &KeptFile) -> Option<StoodIn> {
    let started = file.started_in(cwd);
    let Ok(folder) = cwd.canonicalize() else {
        let removed_with_all_below_it = started.filter(|started| !started.exists())?;
        return Some(StoodIn {
            folder: cwd.to_path_buf(),
            top: removed_with_all_below_it.to_path_buf(),
            repository: None,
        });
    };
    let (top, repository) = match WorkTree::around(&folder) {
        Some(tree) => (tree.folder().to_path_buf(), Some(tree.repository)),
        None => (started?.canonicalize().ok()?, None),
    };
    Some(StoodIn {
        folder,
        top,
        repository,
    })
}

struct Found {
    runs: Vec<Run>,
    not_read: usize,
}

fn heavy_runs(files: &[KeptFile], asked: &Asked<'_>) -> Found {
    let repository = asked
        .checkout
        .and_then(WorkTree::around)
        .map(|tree| tree.repository);
    let is_of_another = |stood: &StoodIn| {
        stood.repository.is_some() && repository.is_some() && stood.repository != repository
    };
    let mut seen = HashSet::new();
    let mut found = Found {
        runs: Vec::new(),
        not_read: 0,
    };
    for file in files {
        let session = file.session();
        let mut folders: HashMap<&Path, Option<StoodIn>> = HashMap::new();
        for call in &file.kept.calls {
            if call.call.name != BASH_TOOL {
                continue;
            }
            let Some(took) = how_long_a_heavy_call_took(call) else {
                continue;
            };
            let is_copied_into_a_resumed_session = call
                .id
                .as_ref()
                .is_some_and(|id| !seen.insert((id, call.at, &call.call.input)));
            if is_copied_into_a_resumed_session {
                continue;
            }
            let stood = call.cwd.as_deref().and_then(|cwd| {
                let stood = folders.entry(cwd);
                stood.or_insert_with(|| where_it_stood(cwd, file)).as_ref()
            });
            let Some(stood) = stood else {
                let anywhere = Path::new("/");
                let read = read_as_a_job(&call.call.input, anywhere, anywhere);
                found.not_read += usize::from(read != Typed::OnlyWaitsOrPrepares);
                continue;
            };
            if is_of_another(stood) {
                continue;
            }
            match read_as_a_job(&call.call.input, &stood.folder, &stood.top) {
                Typed::OnlyWaitsOrPrepares => {}
                Typed::CannotTell => found.not_read += 1,
                Typed::Runs(job) if asked.offered.has(&job) => {}
                Typed::Runs(job) => {
                    let good = match took {
                        Took::Good(took) => Some(took),
                        Took::CutOffOrFailed => None,
                    }
                    .filter(|took| job.ended_after.is_none_or(|limit| *took < limit));
                    found.runs.push(Run {
                        session: session.clone(),
                        job,
                        good,
                    });
                }
            }
        }
    }
    found
}

fn sessions_in<'r>(runs: impl IntoIterator<Item = &'r Run>) -> usize {
    let sessions: BTreeSet<&Path> = runs.into_iter().map(|run| run.session.as_path()).collect();
    sessions.len()
}

struct Shape<'r> {
    runs: Vec<&'r Run>,
    typed: Vec<(Vec<String>, &'r AsAJob, usize)>,
    good: Vec<SignedDuration>,
}

impl<'r> Shape<'r> {
    fn of(runs: Vec<&'r Run>) -> Shape<'r> {
        let mut by_command: BTreeMap<Vec<String>, Vec<&Run>> = BTreeMap::new();
        for run in &runs {
            by_command.entry(run.job.argv()).or_default().push(run);
        }
        let mut typed: Vec<(Vec<String>, &AsAJob, usize)> = by_command
            .into_iter()
            .map(|(argv, runs)| (argv, &runs[0].job, sessions_in(runs.iter().copied())))
            .collect();
        typed.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        let mut good: Vec<SignedDuration> = runs.iter().filter_map(|run| run.good).collect();
        good.sort_unstable();
        Shape { runs, typed, good }
    }

    fn usual(&self) -> Option<SignedDuration> {
        self.good
            .get(self.good.len().saturating_sub(1) / 2)
            .copied()
    }
}

struct Peaks {
    of_each: Vec<Option<Peak>>,
    not_read: Option<String>,
}

enum Recorded {
    Nothing,
    ByAnotherBuild(String),
    In(Store),
}

fn highest_peaks(database: &Path, wanted: &[(&[String], &AsAJob)]) -> anyhow::Result<Peaks> {
    let mut held: Vec<Option<u64>> = vec![None; wanted.len()];
    let mut with_files = held.clone();
    let recorded = recorded_in(database)?;
    if !wanted.is_empty()
        && let Recorded::In(store) = &recorded
    {
        let programs: Vec<String> = wanted.iter().flat_map(|(_, job)| job.programs()).collect();
        let programs: Vec<&str> = programs.iter().map(String::as_str).collect();
        let mut same: HashMap<Vec<String>, Vec<usize>> = HashMap::new();
        jobs::latest_runs_naming(store.sql()?, &programs, |before| {
            let places = same.entry(before.command).or_insert_with_key(|command| {
                let forms = forms_of(command);
                let is_it = |argv: &[String]| forms.iter().any(|form| form == argv);
                let places = wanted.iter().enumerate();
                places
                    .filter(|(_, (argv, _))| is_it(argv))
                    .map(|(place, _)| place)
                    .collect()
            });
            for place in places {
                held[*place] = held[*place].max(before.held_peak);
                with_files[*place] = with_files[*place].max(before.peak_with_files);
            }
            ControlFlow::Continue(())
        })?;
    }
    let peak = |(held, with_files): (Option<u64>, Option<u64>)| {
        Some(Peak {
            bytes: held.or(with_files)?,
            counts_files: held.is_none(),
        })
    };
    Ok(Peaks {
        of_each: held.into_iter().zip(with_files).map(peak).collect(),
        not_read: match recorded {
            Recorded::ByAnotherBuild(why) => Some(why),
            Recorded::Nothing | Recorded::In(_) => None,
        },
    })
}

fn recorded_in(database: &Path) -> anyhow::Result<Recorded> {
    if !database.exists() {
        return Ok(Recorded::Nothing);
    }
    match Store::open_to_read(database) {
        Err(store::Error::Moved(moved)) if moved.found == STILL_BEING_MADE => Ok(Recorded::Nothing),
        Err(store::Error::Moved(moved)) => Ok(Recorded::ByAnotherBuild(format!(
            "the state is of schema version {}, and this build of wf reads version {}",
            moved.found, moved.understood
        ))),
        opened => Ok(Recorded::In(opened?)),
    }
}

fn name_for(job: &AsAJob, taken: &mut BTreeSet<String>) -> String {
    let words = job.commands();
    let last = words.last().map(Vec::as_slice).unwrap_or_default();
    let said: Vec<String> = last
        .iter()
        .enumerate()
        .take_while(|(nth, word)| *nth == 0 || is_a_plain_word(word))
        .take(3)
        .map(|(_, word)| program_named(word))
        .filter(|word| word != LEFT_OUT)
        .collect();
    let letters: String = said
        .join("_")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let name = match letters.trim_matches('_') {
        "" => NAME_OF_A_COMMAND_WITHOUT_ONE.to_owned(),
        letters => letters.to_lowercase(),
    };
    let mut free = name.clone();
    let mut nth = 2;
    while !taken.insert(free.clone()) {
        free = format!("{name}_{nth}");
        nth += 1;
    }
    free
}

fn is_a_plain_word(word: &str) -> bool {
    word.starts_with(|c: char| c.is_ascii_alphabetic())
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-:".contains(c))
}

fn left_out_in_words(count: usize) -> String {
    let (arguments, look, lie) = if count == 1 {
        ("argument", "looks", "lies")
    } else {
        ("arguments", "look", "lie")
    };
    format!(
        "{count} {arguments} left out, written as {LEFT_OUT}: put back what {look} like a secret or {lie} in a home folder."
    )
}

pub(crate) fn heavy_commands(
    files: &[KeptFile],
    asked: &Asked<'_>,
    checkout: Option<CheckoutFolders>,
) -> anyhow::Result<HeavyCommands> {
    let found = heavy_runs(files, asked);
    let mut by_shape: BTreeMap<String, Vec<&Run>> = BTreeMap::new();
    for run in &found.runs {
        by_shape.entry(run.job.shape()).or_default().push(run);
    }
    let mut shapes: Vec<Shape<'_>> = by_shape
        .into_values()
        .filter(|runs| sessions_in(runs.iter().copied()) >= FEWEST_SESSIONS)
        .map(Shape::of)
        .collect();
    shapes.sort_by_key(|shape| {
        std::cmp::Reverse((sessions_in(shape.runs.iter().copied()), shape.usual()))
    });
    shapes.truncate(asked.top);
    let wanted: Vec<(&[String], &AsAJob)> = shapes
        .iter()
        .map(|shape| (shape.typed[0].0.as_slice(), shape.typed[0].1))
        .collect();
    let peaks = highest_peaks(asked.database, &wanted)?;
    let home = std::env::home_dir();
    let mut taken = asked.offered.names.clone();
    let commands = shapes
        .iter()
        .zip(peaks.of_each)
        .map(|(shape, peak)| {
            let kept = without_private_words(shape.typed[0].1, home.as_deref());
            let argv = kept.job.argv();
            let measure = measure_with(&asked.offered.program, &argv);
            let declare = shape.good.last().map(|longest| {
                Declared {
                    name: &name_for(&kept.job, &mut taken),
                    argv: &argv,
                    longest: *longest,
                    peak,
                    measure_with: &measure,
                    peaks_are_read: peaks.not_read.is_none(),
                    left_out: kept.left_out,
                }
                .lines()
            });
            let others = shape.typed.iter().skip(1).take(OTHERS_NAMED);
            let in_ms = |took: SignedDuration| i64::try_from(took.as_millis()).unwrap_or(i64::MAX);
            HeavyCommand {
                shape: secrets::Secrets::default().hide(&kept.job.shape()),
                command: shell_join(&argv),
                sessions: sessions_in(shape.runs.iter().copied()),
                runs: shape.runs.len(),
                good_runs: shape.good.len(),
                usual_ms: shape.usual().map(in_ms),
                longest_ms: shape.good.last().copied().map(in_ms),
                memory_peak: peak,
                arguments_left_out: kept.left_out,
                others_of_this_shape: others
                    .map(|(_, job, sessions)| Other {
                        command: shell_join(
                            &without_private_words(job, home.as_deref()).job.argv(),
                        ),
                        sessions: *sessions,
                    })
                    .collect(),
                declare,
                measure_with: peak.is_none().then_some(measure),
            }
        })
        .collect();
    Ok(HeavyCommands {
        checkout,
        commands,
        not_read_as_one_command: found.not_read,
        peaks_not_read: peaks.not_read,
    })
}

fn in_words(ms: i64) -> String {
    let seconds = SignedDuration::from_millis(ms).as_secs();
    format!("{:#}", SignedDuration::from_secs(seconds))
}

fn counted(count: usize, what: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {what}{s}")
}

impl HeavyCommand {
    fn human(&self) -> String {
        let times = match (self.usual_ms, self.longest_ms) {
            (Some(usual), Some(longest)) => format!(
                "{} good, usually {}, at longest {}",
                self.good_runs,
                in_words(usual),
                in_words(longest)
            ),
            _ => String::from("none good: each failed or was cut off"),
        };
        let mut lines = vec![
            self.shape.clone(),
            format!(
                "  {}, {}, {times}",
                counted(self.sessions, "session"),
                counted(self.runs, "run")
            ),
        ];
        if let Some(peak) = self.memory_peak {
            let files = if peak.counts_files {
                ", counting the files it read"
            } else {
                ""
            };
            lines.push(format!(
                "  highest peak as a job: {}{files}",
                bytes_in_words(peak.bytes)
            ));
        }
        if !self.others_of_this_shape.is_empty() {
            lines.push(String::from("  others of this shape:"));
            lines.extend(self.others_of_this_shape.iter().map(|other| {
                format!(
                    "    {} ({})",
                    super::one_line(&other.command),
                    counted(other.sessions, "session")
                )
            }));
        }
        match (&self.declare, &self.measure_with) {
            (Some(declare), _) => lines.push(format!("\n{}", declare.trim_end())),
            (None, measure) => {
                lines.push(String::from(
                    "  no lines, since no good run tells a time limit",
                ));
                if self.arguments_left_out > 0 {
                    lines.push(format!("  {}", left_out_in_words(self.arguments_left_out)));
                }
                lines.extend(
                    measure
                        .iter()
                        .map(|measure| format!("  measure it with: {measure}")),
                );
            }
        }
        lines.join("\n")
    }
}

impl Render for HeavyCommands {
    fn human(&self) -> String {
        let mut sections: Vec<String> = self.checkout.iter().map(CheckoutFolders::human).collect();
        if self.commands.is_empty() {
            sections.push(format!(
                "no command took more than {} seconds in {FEWEST_SESSIONS} sessions and could be a job",
                HEAVY_FROM.as_secs()
            ));
        }
        sections.extend(self.commands.iter().map(HeavyCommand::human));
        if let Some(why) = &self.peaks_not_read {
            sections.push(format!("no memory peak was read: {why}"));
        }
        if self.not_read_as_one_command > 0 {
            sections.push(format!(
                "not listed: {} of more than {} seconds that could not be read as one command a job could run",
                counted(self.not_read_as_one_command, "call"),
                HEAVY_FROM.as_secs()
            ));
        }
        sections.join("\n\n")
    }
}
