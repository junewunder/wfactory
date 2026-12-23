use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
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
pub const LINES_IN_WORDS: usize = 20;
const CLOSES_WHAT_CAME_BEFORE: &str = "})];,";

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
    Ok(SharedFixes {
        units_compared: carried.len(),
        shared: shared_by(&carried),
        unread,
    })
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
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    run: usize,
    first: usize,
}

struct Shared {
    places: Vec<Place>,
    len: usize,
}

pub fn shared_by(carried: &[Carried]) -> Vec<SharedFix> {
    let mut runs_by_path: BTreeMap<&str, Vec<Run<'_>>> = BTreeMap::new();
    let mut texts = HashMap::new();
    for (unit, work) in carried.iter().enumerate() {
        for lines in work.stages.iter().flat_map(|stage| {
            stage.chunk_by(|one, next| one.path == next.path && one.line + 1 == next.line)
        }) {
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

impl<'a> Run<'a> {
    fn of(unit: usize, lines: &'a [AddedLine], texts: &mut HashMap<String, usize>) -> Run<'a> {
        let compared = lines
            .iter()
            .enumerate()
            .filter_map(|(line, added)| {
                let text = as_compared(&added.text);
                let says_something = text.contains(char::is_alphanumeric);
                let next = texts.len();
                (!text.is_empty()).then(|| Compared {
                    line,
                    text: *texts.entry(text).or_insert(next),
                    says_something,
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

fn units_at(places: &[Place], runs: &[Run<'_>]) -> BTreeSet<usize> {
    places.iter().map(|place| runs[place.run].unit).collect()
}

fn by_text_at(offset: usize, places: &[Place], runs: &[Run<'_>]) -> BTreeMap<usize, Vec<Place>> {
    let mut by_text: BTreeMap<usize, Vec<Place>> = BTreeMap::new();
    for place in places {
        if let Some(line) = runs[place.run].compared.get(place.first + offset) {
            by_text.entry(line.text).or_default().push(*place);
        }
    }
    by_text
}

fn all_follow_the_same_line(places: &[Place], runs: &[Run<'_>]) -> bool {
    let mut before = places.iter().map(|place| {
        let before = place.first.checked_sub(1)?;
        Some(runs[place.run].compared[before].text)
    });
    let first = before.next().flatten();
    first.is_some() && before.all(|text| text == first)
}

fn shared_runs(runs: &[Run<'_>]) -> Vec<Shared> {
    let everywhere: Vec<Place> = runs
        .iter()
        .enumerate()
        .flat_map(|(run, of)| (0..of.compared.len()).map(move |first| Place { run, first }))
        .collect();
    let mut open: Vec<(Vec<Place>, usize)> = by_text_at(0, &everywhere, runs)
        .into_values()
        .map(|places| (places, 1))
        .collect();
    let mut found = Vec::new();
    while let Some((places, mut len)) = open.pop() {
        if units_at(&places, runs).len() < 2 || all_follow_the_same_line(&places, runs) {
            continue;
        }
        let longer = loop {
            let longer = by_text_at(len, &places, runs);
            if !longer.values().any(|same| same.len() == places.len()) {
                break longer;
            }
            len += 1;
        };
        open.extend(longer.into_values().map(|places| (places, len + 1)));
        let shared = Shared { places, len };
        if shared.lines_that_say_something(runs) >= MIN_SHARED_LINES {
            found.push(shared);
        }
    }
    found
}

fn told_once(mut found: Vec<Shared>, runs: &[Run<'_>]) -> Vec<Shared> {
    found.sort_by_cached_key(|shared| {
        (
            Reverse(units_at(&shared.places, runs).len()),
            Reverse(shared.lines_that_say_something(runs)),
            Reverse(shared.len),
            shared.places.iter().min().copied(),
        )
    });
    let mut told: Vec<Vec<bool>> = runs
        .iter()
        .map(|run| vec![false; run.compared.len()])
        .collect();
    found.retain(|shared| {
        let news: Vec<Place> = shared
            .places
            .iter()
            .filter(|place| {
                let said = &runs[place.run].compared;
                shared
                    .range_at(place)
                    .filter(|at| said[*at].says_something && !told[place.run][*at])
                    .count()
                    >= MIN_SHARED_LINES
            })
            .copied()
            .collect();
        let is_news = units_at(&news, runs).len() > 1;
        if is_news {
            for place in &shared.places {
                told[place.run][shared.range_at(place)].fill(true);
            }
        }
        is_news
    });
    found
}

impl Shared {
    fn range_at(&self, place: &Place) -> std::ops::Range<usize> {
        place.first..place.first + self.len
    }

    fn lines_that_say_something(&self, runs: &[Run<'_>]) -> usize {
        self.places.first().map_or(0, |place| {
            runs[place.run].compared[self.range_at(place)]
                .iter()
                .filter(|line| line.says_something)
                .count()
        })
    }

    fn record(&self, path: &str, runs: &[Run<'_>], carried: &[Carried]) -> SharedFix {
        let first = self.places.iter().min();
        let lines: Vec<String> = first
            .map(|place| {
                let run = &runs[place.run];
                let compared = &run.compared[self.range_at(place)];
                let (from, to) = (compared[0].line, compared[self.len - 1].line);
                run.lines[from..=to]
                    .iter()
                    .map(|added| added.text.trim_end().to_owned())
                    .skip_while(|line| {
                        line.chars()
                            .all(|c| c.is_whitespace() || CLOSES_WHAT_CAME_BEFORE.contains(c))
                    })
                    .collect()
            })
            .unwrap_or_default();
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
            format!("  lines: {}", self.lines.len()),
        ];
        said.extend(
            self.lines
                .iter()
                .take(LINES_IN_WORDS)
                .map(|line| format!("    {line}").trim_end().to_owned()),
        );
        if self.lines.len() > LINES_IN_WORDS {
            said.push(format!(
                "    and {} more, all in --json",
                self.lines.len() - LINES_IN_WORDS
            ));
        }
        said.join("\n")
    }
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
