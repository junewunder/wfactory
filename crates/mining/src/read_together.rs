use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::num::NonZeroUsize;
use std::panic::resume_unwind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use serde::Serialize;
use serde_json::Value;
use wf::report::shell::{
    Ran, everything_ran_in_the_past_with_folders_as_named, files_written, files_written_around,
};
use wf::report::{BASH_TOOL, EDIT_TOOLS, READ_TOOL, nearest_rank, read_path};

use crate::calls::{Call, Calls, Session, SessionCalls};
use crate::change::{HadIt, chance_of_so_few};
use crate::detectors::DETECTORS;
use crate::friction::Kind;
use crate::jobs_directory::resolved;
use crate::judged::{Coverage, Findings, session_in_words};
use crate::offered::counted;

pub const FEWEST_SESSIONS_OF_A_GROUP: usize = 5;
pub const FEWEST_TIMES_AS_OFTEN: usize = 2;
pub const FEWEST_SESSIONS_FOR_ANY_GROUP: usize = FEWEST_SESSIONS_OF_A_GROUP * FEWEST_TIMES_AS_OFTEN;
pub const MOST_FALSE_PAIRS: f64 = 0.05;

const MOST_THREADS: usize = 4;
const MOST_GROUPS_SHOWN: usize = 10;
const MOST_SESSIONS_SHOWN: usize = 5;
const KNOWN_ONLY_TO_THE_SHELL: [char; 4] = ['$', '`', '*', '?'];
const DEVICES: &str = "/dev";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileOfAGroup {
    pub path: String,
    pub sessions: usize,
    pub share_that_read_the_group: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReadIn {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opened_session: Option<String>,
    pub unit_title: Option<String>,
    pub unit: Option<i64>,
    pub attempt: Option<i64>,
    pub job: Option<i64>,
    pub run: usize,
    pub calls_before_first_edit: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Group {
    pub files: Vec<FileOfAGroup>,
    pub sessions: usize,
    pub sessions_expected: f64,
    pub calls_before_first_edit: usize,
    pub median_calls_before_first_edit: f64,
    pub read_in: Vec<ReadIn>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReadTogether {
    #[serde(flatten)]
    pub coverage: Coverage,
    pub sessions_that_read_a_file: usize,
    pub fewest_sessions_for_any_group: usize,
    pub groups: Vec<Group>,
    pub groups_mostly_in_one_above: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_transcripts_at: Option<PathBuf>,
}

struct Reader {
    session: Session,
    files: BTreeSet<String>,
    calls_before_first_edit: Vec<BTreeSet<String>>,
}

struct FileRead {
    path: PathBuf,
    written_earlier_in_the_call: bool,
}

fn whole_path(calls: &Calls, folder: Option<&Path>, named: &str) -> Option<PathBuf> {
    let path = match named.strip_prefix("~/") {
        Some(below) => calls.home.as_ref()?.join(below),
        None if Path::new(named).is_absolute() => PathBuf::from(named),
        None => folder?.join(named),
    };
    Some(resolved(&path))
}

fn is_one_file(path: &Path) -> bool {
    !path.starts_with(DEVICES) && !path.to_string_lossy().contains(KNOWN_ONLY_TO_THE_SHELL)
}

fn is_written_before_it_is_read(command: &str, folder: &Path, named: &str, path: &Path) -> bool {
    let was_read = Cell::new(false);
    let is_the_first_read =
        |ran: &Ran| ran.reads().iter().any(|read| read == named) && !was_read.replace(true);
    files_written_around(command, folder, is_the_first_read)
        .before
        .named
        .iter()
        .any(|written| written == path)
}

fn did_nothing(call: &Call) -> bool {
    call.result
        .as_ref()
        .is_some_and(|result| result.refused || (result.failed && call.logged.tool != BASH_TOOL))
}

fn edited_path(input: &str) -> Option<String> {
    read_path(input).or_else(|| {
        let whole: Value = serde_json::from_str(input).ok()?;
        whole["notebook_path"].as_str().map(String::from)
    })
}

fn read_and_written(calls: &Calls, call: &Call) -> (Vec<FileRead>, Vec<PathBuf>) {
    let folder = calls.directory(call).unwrap_or(Path::new(""));
    let input = &call.logged.input;
    let tool = call.logged.tool.as_str();
    if tool == READ_TOOL {
        let path = read_path(input).and_then(|path| whole_path(calls, Some(folder), &path));
        let read = path.map(|path| FileRead {
            path,
            written_earlier_in_the_call: false,
        });
        return (read.into_iter().collect(), Vec::new());
    }
    if EDIT_TOOLS.contains(&tool) {
        let path = edited_path(input).and_then(|path| whole_path(calls, Some(folder), &path));
        return (Vec::new(), path.into_iter().collect());
    }
    if tool != BASH_TOOL {
        return (Vec::new(), Vec::new());
    }
    let written = files_written(input, folder).named;
    let read = everything_ran_in_the_past_with_folders_as_named(input, folder)
        .iter()
        .flat_map(|ran_in| {
            let named = ran_in.ran.reads().into_iter();
            named.map(|named| (ran_in.folder.as_deref(), named))
        })
        .filter_map(|(folder, named)| Some((whole_path(calls, folder, &named)?, named)))
        .filter(|(path, _)| is_one_file(path))
        .map(|(path, named)| FileRead {
            written_earlier_in_the_call: written.contains(&path)
                && is_written_before_it_is_read(input, folder, &named, &path),
            path,
        })
        .collect();
    (read, written)
}

impl Reader {
    fn of(calls: &Calls, session: &SessionCalls) -> Reader {
        let before_first_edit: HashSet<i64> = calls
            .before_first_edit(session)
            .iter()
            .map(|call| call.logged.n)
            .collect();
        let mut reader = Reader {
            session: session.session,
            files: BTreeSet::new(),
            calls_before_first_edit: Vec::new(),
        };
        let mut wrote: BTreeSet<PathBuf> = BTreeSet::new();
        for call in session.calls.iter().filter(|call| !did_nothing(call)) {
            let (read, written) = read_and_written(calls, call);
            let files: BTreeSet<String> = read
                .into_iter()
                .filter(|read| !read.written_earlier_in_the_call && !wrote.contains(&read.path))
                .map(|read| calls.in_work_tree(call, &read.path.to_string_lossy()))
                .filter(|path| !Path::new(path).starts_with(lane::GATHERED_DIR))
                .collect();
            wrote.extend(written);
            reader.files.extend(files.iter().cloned());
            if before_first_edit.contains(&call.logged.n) && !files.is_empty() {
                reader.calls_before_first_edit.push(files);
            }
        }
        reader
    }

    fn calls_for(&self, paths: &[&str]) -> usize {
        self.calls_before_first_edit
            .iter()
            .filter(|files| paths.iter().any(|path| files.contains(*path)))
            .count()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Those(Vec<u64>);

impl Those {
    fn none_of(all: usize) -> Those {
        Those(vec![0; all.div_ceil(64)])
    }

    fn add(&mut self, at: usize) {
        self.0[at / 64] |= 1 << (at % 64);
    }

    fn has(&self, at: usize) -> bool {
        self.0[at / 64] & (1 << (at % 64)) != 0
    }

    fn and(&self, other: &Those) -> Those {
        Those(self.0.iter().zip(&other.0).map(|(a, b)| a & b).collect())
    }

    fn shared_with(&self, other: &Those) -> usize {
        let both = self.0.iter().zip(&other.0).map(|(a, b)| a & b);
        both.map(|word| word.count_ones() as usize).sum()
    }

    fn count(&self) -> usize {
        self.0.iter().map(|word| word.count_ones() as usize).sum()
    }
}

struct Found {
    files: BTreeSet<usize>,
    sessions: Those,
    expected: f64,
}

impl Found {
    fn reads_spared(&self) -> f64 {
        (self.files.len() - 1) as f64 * (self.sessions.count() as f64 - self.expected)
    }
}

struct Search {
    sessions: usize,
    read_in: Vec<Those>,
    most_chance: f64,
}

impl Search {
    fn among(sessions: usize, read_in: Vec<Those>) -> Search {
        let pairs = read_in.len() * read_in.len().saturating_sub(1) / 2;
        Search {
            sessions,
            read_in,
            most_chance: MOST_FALSE_PAIRS / pairs.max(1) as f64,
        }
    }

    fn sessions_with(&self, files: impl Iterator<Item = usize>) -> Option<Those> {
        files
            .map(|file| self.read_in[file].clone())
            .reduce(|all, one| all.and(&one))
    }

    fn is_often_enough(&self, together: usize, rest: usize, alone: usize) -> bool {
        together * self.sessions >= FEWEST_TIMES_AS_OFTEN * rest * alone
    }

    fn chance_of_sharing(&self, together: usize, rest: usize, alone: usize) -> f64 {
        let without_the_file = HadIt {
            sessions: rest - together,
            judged: rest,
        };
        let elsewhere = HadIt {
            sessions: self.sessions + together - rest - alone,
            judged: self.sessions - rest,
        };
        chance_of_so_few(elsewhere, without_the_file)
    }

    fn judged(&self, files: BTreeSet<usize>) -> Option<Found> {
        let sessions = self.sessions_with(files.iter().copied())?;
        let together = sessions.count();
        if together < FEWEST_SESSIONS_OF_A_GROUP {
            return None;
        }
        let mut most_expected: f64 = 0.0;
        for file in &files {
            let others = files.iter().copied().filter(|other| other != file);
            let rest = self.sessions_with(others)?.count();
            let alone = self.read_in[*file].count();
            if !self.is_often_enough(together, rest, alone)
                || self.chance_of_sharing(together, rest, alone) > self.most_chance
            {
                return None;
            }
            most_expected = most_expected.max((rest * alone) as f64 / self.sessions as f64);
        }
        Some(Found {
            files,
            sessions,
            expected: most_expected,
        })
    }

    fn grown(&self, mut group: Found, seen: &mut HashSet<BTreeSet<usize>>) -> Option<Found> {
        while seen.insert(group.files.clone()) {
            let before = group.sessions.count();
            let spared = group.reads_spared();
            let could_spare_more = |file: &usize| {
                let together = group.sessions.shared_with(&self.read_in[*file]);
                together >= FEWEST_SESSIONS_OF_A_GROUP
                    && (group.files.len() * together) as f64 > spared
                    && self.is_often_enough(together, before, self.read_in[*file].count())
            };
            let best = (0..self.read_in.len())
                .filter(|file| !group.files.contains(file))
                .filter(could_spare_more)
                .filter_map(|file| {
                    let files = group.files.iter().copied().chain([file]).collect();
                    self.judged(files)
                })
                .filter(|larger| larger.reads_spared() > spared)
                .reduce(|best, next| {
                    if next.reads_spared() > best.reads_spared() {
                        next
                    } else {
                        best
                    }
                });
            match best {
                Some(larger) => group = larger,
                None => return Some(group),
            }
        }
        None
    }

    fn groups(&self) -> Vec<Found> {
        let files = 0..self.read_in.len();
        let mut seen = HashSet::new();
        let mut ranked = Vec::new();
        for one in files.clone() {
            for other in files.clone().skip(one + 1) {
                if self.read_in[one].shared_with(&self.read_in[other]) >= FEWEST_SESSIONS_OF_A_GROUP
                    && let Some(pair) = self.judged(BTreeSet::from([one, other]))
                {
                    ranked.extend(self.grown(pair, &mut seen));
                }
            }
        }
        ranked.sort_by(|a, b| {
            b.reads_spared()
                .total_cmp(&a.reads_spared())
                .then_with(|| b.sessions.count().cmp(&a.sessions.count()))
                .then_with(|| a.files.cmp(&b.files))
        });
        ranked
    }
}

fn without_those_mostly_in_one_above(ranked: Vec<Found>) -> Vec<Found> {
    let mut kept: Vec<Found> = Vec::new();
    for group in ranked {
        let is_mostly_above = kept.iter().any(|above| {
            let shared = above.files.intersection(&group.files).count();
            2 * shared > group.files.len()
        });
        if !is_mostly_above {
            kept.push(group);
        }
    }
    kept
}

fn readers_of(calls: &Calls, sessions: &[&SessionCalls]) -> Vec<Reader> {
    let threads = thread::available_parallelism()
        .map_or(1, NonZeroUsize::get)
        .min(MOST_THREADS);
    let next = AtomicUsize::new(0);
    let read_some = || {
        let mut some = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(session) = sessions.get(at) else {
                return some;
            };
            let reader = Reader::of(calls, session);
            if !reader.files.is_empty() {
                some.push((at, reader));
            }
        }
    };
    let mut readers: Vec<(usize, Reader)> = thread::scope(|scope| {
        let started: Vec<_> = (0..threads).map(|_| scope.spawn(read_some)).collect();
        started
            .into_iter()
            .flat_map(|one| one.join().unwrap_or_else(|panic| resume_unwind(panic)))
            .collect()
    });
    readers.sort_by_key(|(at, _)| *at);
    readers.into_iter().map(|(_, reader)| reader).collect()
}

pub fn read_together(calls: &Calls) -> ReadTogether {
    let mut judged_as_reads = DETECTORS
        .iter()
        .filter(|detector| detector.kind == Kind::Read)
        .map(|detector| Findings::of(detector, calls));
    let not_judged = judged_as_reads
        .next()
        .map(|found| {
            let with_a_read = found.by_shape.values().flatten();
            found.not_judged(&with_a_read.map(|call| call.session).collect())
        })
        .unwrap_or_default();
    let judged: Vec<&SessionCalls> = calls
        .sessions
        .iter()
        .filter(|session| !not_judged.contains_key(&session.session))
        .collect();
    let readers = readers_of(calls, &judged);
    let mut read_in: BTreeMap<&str, Those> = BTreeMap::new();
    for (at, reader) in readers.iter().enumerate() {
        for path in &reader.files {
            read_in
                .entry(path)
                .or_insert_with(|| Those::none_of(readers.len()))
                .add(at);
        }
    }
    let (paths, read_in): (Vec<&str>, Vec<Those>) = read_in
        .into_iter()
        .filter(|(_, those)| {
            let sessions = those.count();
            sessions >= FEWEST_SESSIONS_OF_A_GROUP
                && sessions * FEWEST_TIMES_AS_OFTEN <= readers.len()
        })
        .unzip();
    let search = Search::among(readers.len(), read_in);
    let ranked = search.groups();
    let all = ranked.len();
    let kept = without_those_mostly_in_one_above(ranked);
    ReadTogether {
        coverage: Coverage::new(calls.sessions.len(), not_judged.len(), not_judged.values()),
        sessions_that_read_a_file: readers.len(),
        fewest_sessions_for_any_group: FEWEST_SESSIONS_FOR_ANY_GROUP,
        groups_mostly_in_one_above: all - kept.len(),
        groups: kept
            .iter()
            .map(|found| Group::of(calls, &search, &paths, &readers, found))
            .collect(),
        no_transcripts_at: None,
    }
}

impl Group {
    fn of(
        calls: &Calls,
        search: &Search,
        paths: &[&str],
        readers: &[Reader],
        found: &Found,
    ) -> Group {
        let sessions = found.sessions.count();
        let of_the_group: Vec<&str> = found.files.iter().map(|file| paths[*file]).collect();
        let read_in: Vec<ReadIn> = readers
            .iter()
            .enumerate()
            .filter(|(at, _)| found.sessions.has(*at))
            .map(|(_, reader)| {
                let key = reader.session.key;
                ReadIn {
                    opened_session: calls.opened_session(reader.session),
                    unit_title: key
                        .unit()
                        .and_then(|unit| calls.unit_titles.get(&unit).cloned()),
                    unit: key.unit(),
                    attempt: key.attempt(),
                    job: key.job(),
                    run: reader.session.run,
                    calls_before_first_edit: reader.calls_for(&of_the_group),
                }
            })
            .collect();
        let mut taken: Vec<f64> = read_in
            .iter()
            .map(|read| read.calls_before_first_edit as f64)
            .collect();
        taken.sort_by(f64::total_cmp);
        Group {
            files: found
                .files
                .iter()
                .map(|file| {
                    let all = search.read_in[*file].count();
                    FileOfAGroup {
                        path: paths[*file].to_owned(),
                        sessions: all,
                        share_that_read_the_group: sessions as f64 / all as f64,
                    }
                })
                .collect(),
            sessions,
            sessions_expected: found.expected,
            calls_before_first_edit: read_in
                .iter()
                .map(|read| read.calls_before_first_edit)
                .sum(),
            median_calls_before_first_edit: nearest_rank(&taken, 0.5),
            read_in,
        }
    }

    fn human(&self) -> String {
        let mut lines = vec![
            format!(
                "{} read together in {}, where separate counts explain {:.1}",
                counted(self.files.len(), "file"),
                counted(self.sessions, "session"),
                self.sessions_expected
            ),
            format!(
                "calls that read them before the first edit: {}, median in a session: {}",
                self.calls_before_first_edit, self.median_calls_before_first_edit
            ),
        ];
        lines.extend(self.files.iter().map(|file| {
            format!(
                "  {}: {:.0}% of the {} that read it read the whole group",
                file.path,
                file.share_that_read_the_group * 100.0,
                counted(file.sessions, "session")
            )
        }));
        lines.push(String::from("sessions:"));
        lines.extend(
            self.read_in
                .iter()
                .take(MOST_SESSIONS_SHOWN)
                .map(ReadIn::human),
        );
        lines.extend(and_more(self.read_in.len(), MOST_SESSIONS_SHOWN));
        lines.join("\n")
    }
}

impl ReadIn {
    fn human(&self) -> String {
        let session = session_in_words(
            self.opened_session.as_deref(),
            self.unit_title.as_deref(),
            self.unit,
            self.attempt,
            self.job,
        );
        format!(
            "  {session}: {} before the first edit",
            counted(self.calls_before_first_edit, "call")
        )
    }
}

fn and_more(all: usize, shown: usize) -> Option<String> {
    let left = all.saturating_sub(shown);
    (left > 0).then(|| format!("  and {left} more, which --json lists"))
}

impl ReadTogether {
    pub fn human(&self) -> String {
        let mut sections = vec![format!(
            "{}\njudged sessions that read a file: {}",
            self.coverage.human(),
            self.sessions_that_read_a_file
        )];
        if self.sessions_that_read_a_file < self.fewest_sessions_for_any_group {
            sections.push(format!(
                "too few sessions for any group: it takes at least {} that read a file",
                self.fewest_sessions_for_any_group
            ));
        } else if self.groups.is_empty() {
            sections.push(String::from(
                "no files were read together clearly more often than their separate counts explain",
            ));
        }
        sections.extend(self.groups.iter().take(MOST_GROUPS_SHOWN).map(Group::human));
        sections.extend(and_more(self.groups.len(), MOST_GROUPS_SHOWN));
        if self.groups_mostly_in_one_above > 0 {
            sections.push(format!(
                "groups left out because one above holds most of their files: {}",
                self.groups_mostly_in_one_above
            ));
        }
        sections.extend(self.no_transcripts_at.as_ref().map(|folder| {
            format!(
                "sessions someone opened are not known: Claude Code keeps their transcripts in {}, which does not exist",
                folder.display()
            )
        }));
        sections.join("\n\n")
    }
}
