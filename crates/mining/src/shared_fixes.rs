use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::path::Path;

use machines::Machine;
use rusqlite::params;
use serde::Serialize;
use store::Store;
use wf::{Timestamp, Unit, UnitId, UnitState};

use crate::added_lines::AddedLine;
use crate::friction::{Kind, name_of};
use crate::unit_work::{Checkout, NamedUnit, Unread, is_in_flight};

pub const MIN_SHARED_LINES: usize = 3;
pub const MIN_LINES_THAT_SAY_SOMETHING: usize = 3;
pub const MIN_THAT_SAY_SOMETHING_AROUND_A_WHOLE_BLOCK: usize = 2;
pub const LINES_IN_WORDS: usize = 20;
const CLOSES_WHAT_CAME_BEFORE: &str = "})];,";
const OPENS_A_BLOCK: [char; 3] = ['{', '(', '['];
const CLOSES_A_BLOCK: [char; 3] = ['}', ')', ']'];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SharedFix {
    pub title: String,
    pub name: String,
    pub kind: Kind,
    pub path: String,
    pub lines: Vec<String>,
    pub units: Vec<NamedUnit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SharedFixes {
    pub units_compared: usize,
    pub shared: Vec<SharedFix>,
    pub unread: Vec<Unread>,
}

pub struct Carried {
    pub unit: NamedUnit,
    pub stages: Vec<Vec<AddedLine>>,
}

pub fn shared_fixes(
    root: &Path,
    state_dir: &Path,
    units: &[Unit],
    finished_since: Option<Timestamp>,
) -> anyhow::Result<SharedFixes> {
    let (carried, unread) = read_work(root, state_dir, units, finished_since)?;
    Ok(SharedFixes {
        units_compared: carried.len(),
        shared: shared_by(&carried),
        unread,
    })
}

pub(crate) fn read_work(
    root: &Path,
    state_dir: &Path,
    units: &[Unit],
    finished_since: Option<Timestamp>,
) -> anyhow::Result<(Vec<Carried>, Vec<Unread>)> {
    let store = Store::open_to_read(&state_dir.join(wf::DATABASE_FILE))?;
    let finished = match finished_since {
        Some(since) => finished_units(&store, since)?,
        None => BTreeSet::new(),
    };
    let checkout = Checkout::at(root, state_dir)?;
    let mut carried = Vec::new();
    let mut unread = Vec::new();
    for unit in units.iter().filter(|unit| {
        is_in_flight(unit) || (unit.state == UnitState::Done && finished.contains(&unit.id))
    }) {
        let named = NamedUnit::of(unit);
        match checkout.added_by(&store, unit) {
            Ok(stages) => carried.push(Carried {
                unit: named,
                stages,
            }),
            Err(why) => unread.push(Unread {
                unit: named,
                why: format!("{why:#}"),
            }),
        }
    }
    Ok((carried, unread))
}

fn finished_units(store: &Store, since: Timestamp) -> anyhow::Result<BTreeSet<UnitId>> {
    Ok(store
        .sql()?
        .prepare(
            "SELECT DISTINCT subject FROM transition
             WHERE machine = ?1 AND to_state = ?2 AND at >= ?3",
        )?
        .query_map(
            params![
                UnitState::NAME,
                UnitState::Done.to_string(),
                since.as_millisecond()
            ],
            |row| row.get(0).map(UnitId),
        )?
        .collect::<Result<_, _>>()?)
}

struct Run<'a> {
    unit: usize,
    lines: Vec<&'a AddedLine>,
    compared: Vec<Compared>,
}

#[derive(Clone, Copy)]
struct Compared {
    line: usize,
    text: usize,
    says_something: bool,
    only_closes: bool,
    opens_a_block: bool,
    closes_a_block: bool,
}

#[derive(Clone, Copy)]
struct EvenlySpaced {
    run: usize,
    first: usize,
    step: usize,
    count: usize,
}

struct Shared {
    places: Vec<EvenlySpaced>,
    len: usize,
}

pub fn shared_by(carried: &[Carried]) -> Vec<SharedFix> {
    let mut runs_by_path: BTreeMap<&str, Vec<Run<'_>>> = BTreeMap::new();
    let mut texts = HashMap::new();
    for (unit, work) in carried.iter().enumerate() {
        for lines in work.runs() {
            runs_by_path
                .entry(&lines[0].path)
                .or_default()
                .push(Run::of(unit, lines, &mut texts));
        }
    }
    let mut shared: Vec<SharedFix> = runs_by_path
        .iter()
        .flat_map(|(path, runs)| {
            told_once(shared_runs(runs), runs)
                .into_iter()
                .map(|found| found.record(path, runs, carried))
        })
        .collect();
    shared.sort_by_key(|fix| (Reverse(fix.units.len()), Reverse(fix.lines.len())));
    shared
}

fn as_compared(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn whole_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> String {
    let mut whole = String::from("\n");
    for line in lines.into_iter().map(as_compared) {
        if !line.is_empty() {
            whole.push_str(&line);
            whole.push('\n');
        }
    }
    whole
}

impl Carried {
    fn runs(&self) -> impl Iterator<Item = &[AddedLine]> {
        self.stages.iter().flat_map(|stage| {
            stage.chunk_by(|one, next| one.path == next.path && one.line + 1 == next.line)
        })
    }

    pub(crate) fn adds(&self, path: &str, lines: &[String]) -> bool {
        let sought = whole_lines(lines.iter().map(String::as_str));
        self.runs()
            .filter(|run| run[0].path == path)
            .any(|run| whole_lines(run.iter().map(|added| added.text.as_str())).contains(&sought))
    }
}

impl<'a> Run<'a> {
    fn of(unit: usize, lines: &'a [AddedLine], texts: &mut HashMap<String, usize>) -> Run<'a> {
        let compared = lines
            .iter()
            .enumerate()
            .filter_map(|(line, added)| {
                let text = as_compared(&added.text);
                let says_something = text.contains(char::is_alphanumeric);
                let only_closes = text
                    .chars()
                    .all(|c| c == ' ' || CLOSES_WHAT_CAME_BEFORE.contains(c));
                let opens_a_block = text.ends_with(OPENS_A_BLOCK);
                let closes_a_block = text.starts_with(CLOSES_A_BLOCK);
                let next = texts.len();
                (!text.is_empty()).then(|| Compared {
                    line,
                    text: *texts.entry(text).or_insert(next),
                    says_something,
                    only_closes,
                    opens_a_block,
                    closes_a_block,
                })
            })
            .collect();
        Run {
            unit,
            lines: lines.iter().collect(),
            compared,
        }
    }
}

impl EvenlySpaced {
    fn one(run: usize, first: usize) -> EvenlySpaced {
        EvenlySpaced {
            run,
            first,
            step: 0,
            count: 1,
        }
    }

    fn last(&self) -> usize {
        self.first + self.step * (self.count - 1)
    }

    fn firsts(self) -> impl Iterator<Item = usize> {
        (0..self.count).map(move |nth| self.first + self.step * nth)
    }

    fn all_but_the_last_then_the_last(self) -> impl Iterator<Item = EvenlySpaced> {
        let before = (self.count > 1).then(|| EvenlySpaced {
            count: self.count - 1,
            ..self
        });
        before
            .into_iter()
            .chain([EvenlySpaced::one(self.run, self.last())])
    }

    fn joined_without_a_gap(&self, next: &EvenlySpaced, len: usize) -> Option<EvenlySpaced> {
        if self.run != next.run {
            return None;
        }
        let step = next.first - self.last();
        let keeps_step = |places: &EvenlySpaced| places.count == 1 || places.step == step;
        (step <= len && keeps_step(self) && keeps_step(next)).then(|| EvenlySpaced {
            step,
            count: self.count + next.count,
            ..*self
        })
    }

    fn covered(&self, len: usize) -> Range<usize> {
        self.first..self.last() + len
    }
}

fn units_at<'a>(
    places: impl IntoIterator<Item = &'a EvenlySpaced>,
    runs: &[Run<'_>],
) -> BTreeSet<usize> {
    places
        .into_iter()
        .map(|place| runs[place.run].unit)
        .collect()
}

fn how_many(places: &[EvenlySpaced]) -> usize {
    places.iter().map(|places| places.count).sum()
}

fn by_the_line_after(
    len: usize,
    places: &[EvenlySpaced],
    runs: &[Run<'_>],
) -> Vec<Vec<EvenlySpaced>> {
    let mut by_text: BTreeMap<usize, Vec<EvenlySpaced>> = BTreeMap::new();
    for places in places
        .iter()
        .flat_map(|places| places.all_but_the_last_then_the_last())
    {
        let Some(line) = runs[places.run].compared.get(places.first + len) else {
            continue;
        };
        let same = by_text.entry(line.text).or_default();
        let joined = same
            .last()
            .and_then(|before| before.joined_without_a_gap(&places, len + 1));
        if joined.is_some() {
            same.pop();
        }
        same.push(joined.unwrap_or(places));
    }
    by_text.into_values().collect()
}

fn all_follow_the_same_line(places: &[EvenlySpaced], runs: &[Run<'_>]) -> bool {
    let mut before = places.iter().flat_map(|places| {
        places.firsts().take(2).map(|first| {
            let before = first.checked_sub(1)?;
            Some(runs[places.run].compared[before].text)
        })
    });
    let first = before.next().flatten();
    first.is_some() && before.all(|text| text == first)
}

fn are_enough<'a>(lines: impl Iterator<Item = &'a Compared>) -> bool {
    let (mut counted, mut say_something) = (0, 0);
    let (mut has_opened, mut holds_a_whole_block) = (false, false);
    lines.skip_while(|line| line.only_closes).any(|line| {
        counted += 1;
        say_something += usize::from(line.says_something);
        holds_a_whole_block |= has_opened && line.closes_a_block;
        has_opened |= line.opens_a_block;
        let needed = if holds_a_whole_block {
            MIN_THAT_SAY_SOMETHING_AROUND_A_WHOLE_BLOCK
        } else {
            MIN_LINES_THAT_SAY_SOMETHING
        };
        counted >= MIN_SHARED_LINES && say_something >= needed
    })
}

fn shared_runs(runs: &[Run<'_>]) -> Vec<Shared> {
    let everywhere: Vec<EvenlySpaced> = runs
        .iter()
        .enumerate()
        .flat_map(|(run, of)| {
            (0..of.compared.len()).map(move |first| EvenlySpaced::one(run, first))
        })
        .collect();
    let mut open: Vec<(Vec<EvenlySpaced>, usize)> = by_the_line_after(0, &everywhere, runs)
        .into_iter()
        .map(|places| (places, 1))
        .collect();
    let mut found = Vec::new();
    while let Some((mut places, mut len)) = open.pop() {
        if units_at(&places, runs).len() < 2 || all_follow_the_same_line(&places, runs) {
            continue;
        }
        let longer = loop {
            let mut longer = by_the_line_after(len, &places, runs);
            if longer.len() != 1 || how_many(&longer[0]) != how_many(&places) {
                break longer;
            }
            places = longer.remove(0);
            len += 1;
        };
        open.extend(longer.into_iter().map(|places| (places, len + 1)));
        let shared = Shared { places, len };
        if are_enough(shared.compared(runs).iter()) {
            found.push(shared);
        }
    }
    found
}

struct Untold(Vec<usize>);

impl Untold {
    fn indices(&self, lines: &Range<usize>) -> Range<usize> {
        let before = |end: usize| self.0.partition_point(|line| *line < end);
        before(lines.start)..before(lines.end)
    }

    fn are_enough_in(&self, lines: &Range<usize>, run: &Run<'_>) -> bool {
        are_enough(
            self.0[self.indices(lines)]
                .iter()
                .map(|line| &run.compared[*line]),
        )
    }

    fn are_told(&mut self, lines: &Range<usize>) {
        self.0.drain(self.indices(lines));
    }
}

fn told_once(mut found: Vec<Shared>, runs: &[Run<'_>]) -> Vec<Shared> {
    found.sort_by_cached_key(|shared| {
        (
            Reverse(units_at(&shared.places, runs).len()),
            Reverse(shared.len),
            shared.places.first().map(|place| (place.run, place.first)),
        )
    });
    let mut untold: Vec<Untold> = runs
        .iter()
        .map(|run| Untold((0..run.compared.len()).collect()))
        .collect();
    found.retain(|shared| {
        let news = shared.places.iter().filter(|places| {
            let (untold, run) = (&untold[places.run], &runs[places.run]);
            untold.are_enough_in(&places.covered(shared.len), run)
                && places
                    .firsts()
                    .any(|first| untold.are_enough_in(&(first..first + shared.len), run))
        });
        let is_news = units_at(news, runs).len() > 1;
        if is_news {
            for places in &shared.places {
                untold[places.run].are_told(&places.covered(shared.len));
            }
        }
        is_news
    });
    found
}

impl Shared {
    fn compared<'a>(&self, runs: &'a [Run<'_>]) -> &'a [Compared] {
        let place = &self.places[0];
        &runs[place.run].compared[place.first..place.first + self.len]
    }

    fn record(&self, path: &str, runs: &[Run<'_>], carried: &[Carried]) -> SharedFix {
        let mut compared = self
            .compared(runs)
            .iter()
            .skip_while(|line| line.only_closes)
            .map(|line| line.line);
        let first = compared.next().unwrap_or_default();
        let last = compared.last().unwrap_or(first);
        let lines: Vec<String> = runs[self.places[0].run].lines[first..=last]
            .iter()
            .map(|added| added.text.trim_end().to_owned())
            .collect();
        let compared: Vec<String> = lines
            .iter()
            .map(|line| as_compared(line))
            .filter(|line| !line.is_empty())
            .collect();
        SharedFix {
            title: compared
                .iter()
                .find(|line| line.contains(char::is_alphanumeric))
                .cloned()
                .unwrap_or_default(),
            name: name_of(Kind::SharedFix, &format!("{path}\n{}", compared.join("\n"))),
            kind: Kind::SharedFix,
            path: path.to_owned(),
            lines,
            units: units_at(&self.places, runs)
                .into_iter()
                .map(|unit| carried[unit].unit.clone())
                .collect(),
        }
    }
}

impl SharedFix {
    pub fn human(&self) -> String {
        let units: Vec<String> = self.units.iter().map(NamedUnit::human).collect();
        let mut said = vec![
            format!("{} ({})", self.title, self.name),
            format!("  file: {}", self.path),
            format!("  units: {}", units.join(", ")),
        ];
        said.extend(lines_in_words(&self.lines));
        said.join("\n")
    }
}

pub(crate) fn lines_in_words(lines: &[String]) -> Vec<String> {
    let mut said = vec![format!("  lines: {}", lines.len())];
    said.extend(
        lines
            .iter()
            .take(LINES_IN_WORDS)
            .map(|line| format!("    {line}").trim_end().to_owned()),
    );
    if lines.len() > LINES_IN_WORDS {
        said.push(format!(
            "    and {} more, all in --json",
            lines.len() - LINES_IN_WORDS
        ));
    }
    said
}

impl SharedFixes {
    pub fn human(&self) -> String {
        let mut sections = vec![format!("units compared: {}", self.units_compared)];
        if self.shared.is_empty() {
            sections.push(String::from("no two of them add the same run of lines"));
        }
        sections.extend(self.shared.iter().map(SharedFix::human));
        if !self.unread.is_empty() {
            let unread: Vec<String> = self.unread.iter().map(Unread::human).collect();
            sections.push(unread.join("\n"));
        }
        sections.join("\n\n")
    }
}
