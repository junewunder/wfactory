use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::BufReader;
use std::path::{Component, Path, PathBuf};

use anyhow::Context;
use facts::{OpenedTranscripts, Sessions, What};
use jiff::SignedDuration;
use logdb::EventRow;
use serde::Serialize;
use serde_json::Value;
use wf::Hand;
use wf::report::{BASH_TOOL, READ_TOOL, shell};

use crate::checkout;
use crate::cues::{commands, failed, paths, ran, reads, uses, words};

const STARTED: &str = "worker.selected";
const FIELDS_THAT_NAME_THE_CUE: &[(&str, &str)] = &[
    ("path", paths::KIND.key),
    ("words", words::KIND.key),
    ("command", commands::KIND.key),
    ("read", reads::KIND.key),
    ("failed", failed::KEY),
    ("uses", uses::KIND.key),
];

#[derive(Debug, Default, Serialize)]
pub struct Came {
    pub got: Got,
    pub only_named: OnlyNamed,
}

#[derive(Debug, Default, Serialize)]
pub struct Got {
    #[serde(flatten)]
    count: Count,
    each: Vec<Reached>,
}

#[derive(Debug, Default, Serialize)]
pub struct OnlyNamed {
    #[serde(flatten)]
    count: Count,
    opened_the_file: usize,
    unknown_whether_opened: usize,
    each: Vec<Named>,
}

#[derive(Debug, Default, Serialize)]
struct Count {
    sessions: usize,
    of_lanes: usize,
    people_opened: usize,
}

#[derive(Debug, Clone, Copy, Serialize)]
struct Lane {
    unit: i64,
    attempt: Option<i64>,
}

#[derive(Debug, Serialize)]
struct Reached {
    session: String,
    lane: Option<Lane>,
    moments: Vec<Moment>,
}

#[derive(Debug, Serialize)]
struct Named {
    #[serde(flatten)]
    reached: Reached,
    opened_the_file: Option<bool>,
}

#[derive(Debug, Serialize)]
struct Moment {
    cue: Option<String>,
    by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subagent: Option<String>,
    seconds_in: Option<i64>,
    calls_before: Option<usize>,
    stopped: bool,
}

struct Told {
    guide: String,
    session: String,
    lane: Option<Lane>,
    subagent: Option<String>,
    at_micros: i64,
    cue: Option<String>,
    by: Option<String>,
    from: Option<String>,
    file: PathBuf,
    stopped: bool,
}

type Whom<'t> = (&'t str, &'t str);

pub fn by_guide(
    delivered: &[EventRow],
    held_back: &[EventRow],
    log: &logdb::Reader,
    hand: &Hand<'_>,
) -> anyhow::Result<BTreeMap<String, Came>> {
    let delivered: Vec<Told> = delivered.iter().filter_map(Told::logged).collect();
    let held_back: Vec<Told> = held_back.iter().filter_map(Told::logged).collect();
    let got = by_whom(&delivered);
    let mut only_named = by_whom(&held_back);
    only_named.retain(|whom, _| !got.contains_key(whom));

    let told = || only_named.values().flatten().copied();
    let mut to_follow: BTreeMap<&str, Vec<&Told>> = BTreeMap::new();
    for (_, session) in got.keys() {
        to_follow.entry(session).or_default();
    }
    for told in told() {
        to_follow.entry(&told.session).or_default().push(told);
    }
    let seen = follow(&to_follow, log, hand)?;

    let mut came: BTreeMap<String, Came> = BTreeMap::new();
    for ((guide, session), told) in &got {
        let got = &mut came.entry((*guide).to_owned()).or_default().got;
        let reached = Reached::by(session, told, seen.get(session));
        got.count.add(&reached);
        got.each.push(reached);
    }
    for ((guide, session), told) in &only_named {
        let named = &mut came.entry((*guide).to_owned()).or_default().only_named;
        let seen = seen.get(session);
        let reached = Reached::by(session, told, seen);
        let opened_the_file = seen.and_then(|seen| seen.opened(guide));
        named.count.add(&reached);
        named.opened_the_file += usize::from(opened_the_file == Some(true));
        named.unknown_whether_opened += usize::from(opened_the_file.is_none());
        named.each.push(Named {
            reached,
            opened_the_file,
        });
    }
    Ok(came)
}

fn by_whom(told: &[Told]) -> BTreeMap<Whom<'_>, Vec<&Told>> {
    let mut whom: BTreeMap<Whom<'_>, Vec<&Told>> = BTreeMap::new();
    for told in told {
        whom.entry((&told.guide, &told.session))
            .or_default()
            .push(told);
    }
    for told in whom.values_mut() {
        told.sort_by_key(|told| told.at_micros);
    }
    whom
}

impl Told {
    fn logged(row: &EventRow) -> Option<Told> {
        let text = |name: &str| row.fields[name].as_str().map(str::to_owned);
        let guide = text("guide")?;
        let named_by = FIELDS_THAT_NAME_THE_CUE
            .iter()
            .find_map(|(field, cue)| Some((*cue, text(field)?)));
        let (inferred, by) = named_by.unzip();
        Some(Told {
            session: text("session")?,
            lane: row.fields["unit"].as_i64().map(|unit| Lane {
                unit,
                attempt: row.fields["attempt"].as_i64(),
            }),
            subagent: text("subagent"),
            at_micros: row.at_micros,
            cue: text("cue").or(inferred.map(str::to_owned)),
            by,
            from: text("from"),
            stopped: row.fields["stopped"] == true,
            file: text("file").map_or_else(|| checkout::file_of(&guide), PathBuf::from),
            guide,
        })
    }
}

impl Count {
    fn add(&mut self, reached: &Reached) {
        self.sessions += 1;
        match reached.lane {
            Some(_) => self.of_lanes += 1,
            None => self.people_opened += 1,
        }
    }
}

impl Reached {
    fn by(session: &str, told: &[&Told], seen: Option<&Seen>) -> Reached {
        Reached {
            session: session.to_owned(),
            lane: told.iter().find_map(|told| told.lane),
            moments: told
                .iter()
                .map(|told| Moment {
                    cue: told.cue.clone(),
                    by: told.by.clone(),
                    from: told.from.clone(),
                    subagent: told.subagent.clone(),
                    seconds_in: seen.and_then(|seen| seen.seconds_until(told.at_micros)),
                    calls_before: seen.and_then(|seen| seen.calls_until(told.at_micros)),
                    stopped: told.stopped,
                })
                .collect(),
        }
    }
}

#[derive(Default)]
struct Seen {
    began_micros: Option<i64>,
    calls_at_micros: Option<Vec<i64>>,
    opened: Vec<(String, Option<bool>)>,
}

impl Seen {
    fn seconds_until(&self, at_micros: i64) -> Option<i64> {
        let since = at_micros - self.began_micros?;
        Some(SignedDuration::from_micros(since.max(0)).as_secs())
    }

    fn calls_until(&self, at_micros: i64) -> Option<usize> {
        let calls = self.calls_at_micros.as_ref()?;
        Some(calls.iter().filter(|at| **at <= at_micros).count())
    }

    fn opened(&self, guide: &str) -> Option<bool> {
        let of_it = || self.opened.iter().filter(|(name, _)| name == guide);
        if of_it().any(|(_, opened)| *opened == Some(true)) {
            return Some(true);
        }
        let all_known = of_it().all(|(_, opened)| opened.is_some());
        (all_known && of_it().next().is_some()).then_some(false)
    }
}

fn follow<'t>(
    sessions: &BTreeMap<&'t str, Vec<&Told>>,
    log: &logdb::Reader,
    hand: &Hand<'_>,
) -> anyhow::Result<HashMap<&'t str, Seen>> {
    if sessions.is_empty() {
        return Ok(HashMap::new());
    }
    let mut seen: HashMap<&str, Seen> = HashMap::new();
    for row in log.events(&logdb::Filter {
        name: Some(STARTED.to_owned()),
        limit: u32::MAX,
        ..logdb::Filter::default()
    })? {
        let started = row.fields["session"].as_str();
        if let Some((session, _)) = started.and_then(|it| sessions.get_key_value(it)) {
            let began = &mut seen.entry(*session).or_default().began_micros;
            *began = Some(began.map_or(row.at_micros, |began| began.min(row.at_micros)));
        }
    }
    if hand.root().is_err() {
        return Ok(seen);
    }
    let wanted: BTreeSet<&str> = sessions.keys().copied().collect();
    for found in Sessions::find(hand, &[])?.transcripts_of(&wanted)? {
        if let Some((session, told)) = sessions.get_key_value(found.session.as_str()) {
            let in_the_log = seen.remove(session).unwrap_or_default();
            let mut read = read_transcripts(&found, told)?;
            read.began_micros = read.began_micros.or(in_the_log.began_micros);
            seen.insert(session, read);
        }
    }
    Ok(seen)
}

fn read_transcripts(found: &OpenedTranscripts, told: &[&Told]) -> anyhow::Result<Seen> {
    let mut by_agent: BTreeMap<Option<&str>, Vec<&Told>> = BTreeMap::from([(None, Vec::new())]);
    for told in told {
        let agent = told.subagent.as_deref();
        by_agent.entry(agent).or_default().push(told);
    }
    let mut seen = Seen::default();
    for (agent, told) in by_agent {
        let file = match agent {
            None => Some(found.own.as_path()),
            Some(id) => found.of_subagent(id),
        };
        let guides = told.iter().map(|told| told.guide.clone());
        let Some(file) = file else {
            seen.opened.extend(guides.map(|guide| (guide, None)));
            continue;
        };
        let read = Transcript::read(file, agent.is_none(), &told)?;
        seen.opened.extend(guides.zip(read.opened()));
        if agent.is_none() {
            seen.began_micros = read.began_micros;
            seen.calls_at_micros = Some(read.calls_at_micros);
        }
    }
    Ok(seen)
}

#[derive(Default)]
struct Transcript {
    began_micros: Option<i64>,
    began_in: Option<PathBuf>,
    calls_at_micros: Vec<i64>,
    opens: Vec<bool>,
    is_whole: bool,
}

impl Transcript {
    fn read(file: &Path, is_the_sessions_own: bool, told: &[&Told]) -> anyhow::Result<Transcript> {
        let cannot_read = || format!("cannot read the transcript {}", file.display());
        let mut read = Transcript {
            opens: vec![false; told.len()],
            ..Transcript::default()
        };
        let lines = BufReader::new(File::open(file).with_context(cannot_read)?);
        let broken_lines = facts::read(lines, |event| {
            if is_the_sessions_own && event.by_subagent {
                return;
            }
            let at = event.at.as_microsecond();
            read.began_micros = Some(read.began_micros.map_or(at, |began| began.min(at)));
            if read.began_in.is_none() {
                read.began_in = event.folder;
            }
            if let What::Call {
                tool, input, cwd, ..
            } = event.what
            {
                read.calls_at_micros.push(at);
                read.called(at, &tool, &input, cwd, told);
            }
        })
        .with_context(cannot_read)?;
        read.is_whole = broken_lines == 0;
        Ok(read)
    }

    fn called(&mut self, at: i64, tool: &str, input: &Value, cwd: Option<PathBuf>, told: &[&Told]) {
        let may_open: Vec<usize> = (0..told.len())
            .filter(|index| !self.opens[*index] && at > told[*index].at_micros)
            .collect();
        if may_open.is_empty() {
            return;
        }
        let folder = cwd.or_else(|| self.began_in.clone()).unwrap_or_default();
        let began_in = self.began_in.as_deref().unwrap_or(&folder);
        let read = read_by(tool, input, &folder);
        for index in may_open {
            self.opens[index] = read
                .iter()
                .any(|place| is_in_a_checkout_as(&told[index].file, place, [&folder, began_in]));
        }
    }

    fn opened(&self) -> impl Iterator<Item = Option<bool>> {
        self.opens
            .iter()
            .map(|opened| (*opened || self.is_whole).then_some(*opened))
    }
}

fn read_by(tool: &str, input: &Value, folder: &Path) -> Vec<PathBuf> {
    let read: Vec<PathBuf> = match tool {
        READ_TOOL => input["file_path"]
            .as_str()
            .map(|file| folder.join(file))
            .into_iter()
            .collect(),
        BASH_TOOL => {
            let command = input["command"].as_str().unwrap_or_default();
            shell::everything_ran_in_the_past_with_folders_as_named(command, folder)
                .iter()
                .flat_map(|it| {
                    let folder = it.folder.as_deref().unwrap_or(folder);
                    let named = it.ran.reads().into_iter().chain(it.ran.searches_in());
                    named.filter_map(|word| ran::placed(&word, folder))
                })
                .collect()
        }
        _ => Vec::new(),
    };
    read.iter().map(|place| without_dots(place)).collect()
}

fn without_dots(place: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in place.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                plain.pop();
            }
            part => plain.push(part),
        }
    }
    plain
}

fn is_in_a_checkout_as(file: &Path, place: &Path, worked_in: [&Path; 2]) -> bool {
    place.ends_with(file)
        && place
            .ancestors()
            .nth(file.components().count())
            .is_some_and(|top| {
                worked_in.iter().any(|folder| folder.starts_with(top)) || top.join(".git").exists()
            })
}

impl Came {
    pub fn human(&self) -> Vec<String> {
        let Came { got, only_named } = self;
        if got.each.is_empty() && only_named.each.is_empty() {
            return vec![String::from("  came to no session")];
        }
        let mut lines = vec![format!("  given to {}", got.count.human())];
        lines.extend(got.each.iter().map(Reached::human));
        if !only_named.each.is_empty() {
            let unknown = match only_named.unknown_whether_opened {
                0 => String::new(),
                unknown => format!(", {unknown} unknown"),
            };
            lines.push(format!(
                "  only named to {}; {} opened the file afterwards{unknown}",
                only_named.count.human(),
                only_named.opened_the_file,
            ));
            lines.extend(only_named.each.iter().map(Named::human));
        }
        lines
    }
}

impl Count {
    fn human(&self) -> String {
        format!(
            "{} {}: {} of lanes, {} people opened",
            self.sessions,
            if self.sessions == 1 {
                "session"
            } else {
                "sessions"
            },
            self.of_lanes,
            self.people_opened
        )
    }
}

impl Reached {
    fn human(&self) -> String {
        let whose = match self.lane {
            Some(Lane {
                unit,
                attempt: Some(attempt),
            }) => format!("lane, unit {unit}, attempt {attempt}"),
            Some(Lane {
                unit,
                attempt: None,
            }) => format!("lane, unit {unit}"),
            None => String::from("opened"),
        };
        let moments: Vec<String> = self.moments.iter().map(Moment::human).collect();
        format!("    {} ({whose})  {}", self.session, moments.join("; "))
    }
}

impl Named {
    fn human(&self) -> String {
        let opened = match self.opened_the_file {
            Some(true) => "opened it",
            Some(false) => "did not open it",
            None => "unknown whether it opened it",
        };
        format!("{}; {opened}", self.reached.human())
    }
}

impl Moment {
    fn human(&self) -> String {
        let mut said = match (&self.cue, &self.by) {
            (Some(cue), Some(by)) => format!("{cue}: {by}"),
            (Some(cue), None) => cue.clone(),
            (None, _) => String::from("cue unknown"),
        };
        let time = self
            .seconds_in
            .map(|seconds| format!("{:#}", SignedDuration::from_secs(seconds)));
        let calls = self.calls_before.map(|calls| match calls {
            1 => String::from("1 call"),
            calls => format!("{calls} calls"),
        });
        let how_far: Vec<String> = time.into_iter().chain(calls).collect();
        if !how_far.is_empty() {
            said.push_str(&format!(", after {}", how_far.join(" and ")));
        }
        if self.stopped {
            said.push_str(", and stopped the call");
        }
        if let Some(subagent) = &self.subagent {
            said.push_str(&format!(", to subagent {subagent}"));
        }
        said
    }
}
