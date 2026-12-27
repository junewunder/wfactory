use std::collections::BTreeMap;
use std::fmt;
use std::path::{Component, Path};

use jiff::civil::Date;
use lane::{DIRECTORY_PLACE, PACKAGE_PLACE};
use serde::Serialize;
use toml::{Table, Value};

const GOAL: &str = "goal";
const STEP: &str = "step";
const TITLE: &str = "title";
const NEEDS: &str = "needs";
const DONE_WHEN: &str = "done_when";
const BY_HAND: &str = "by_hand";
const CHECK: &str = "check";
const CLOSED: &str = "closed";
const MERGED: &str = "merged";
const PATH: &str = "path";
const WHO: &str = "who";
const WHEN: &str = "when";
const DONE_WHEN_FORMS: &str =
    "one of { check = \"NAME\" }, { closed = NUMBER }, { merged = NUMBER } and { path = \"PATH\" }";
const BY_HAND_FORMS: &str =
    "by_hand = {} until a person judged it, then by_hand = { who = \"NAME\", when = 2026-01-31 }";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub goal: String,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub title: String,
    pub needs: Vec<usize>,
    pub judged: Judged,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Judged {
    By(DoneWhen),
    ByHand(Option<Said>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoneWhen {
    Check(String),
    Closed(u64),
    Merged(u64),
    Path(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub who: String,
    pub when: Date,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Mistake {
    #[serde(rename = "in")]
    pub place: String,
    pub what: String,
    pub fix: String,
}

impl fmt::Display for Mistake {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}. Fix: {}", self.place, self.what, self.fix)
    }
}

type Wrong = (String, String);

fn wrong(what: impl Into<String>, fix: impl Into<String>) -> Wrong {
    (what.into(), fix.into())
}

struct Mistakes(Vec<Mistake>);

impl Mistakes {
    fn take<T>(&mut self, place: &str, read: Result<T, Wrong>) -> Option<T> {
        read.map_err(|(what, fix)| {
            self.0.push(Mistake {
                place: place.to_owned(),
                what,
                fix,
            });
        })
        .ok()
    }
}

impl Plan {
    pub fn read(text: &str, checks: &[wf::OperatorCheck]) -> Result<Plan, Vec<Mistake>> {
        let mut mistakes = Mistakes(Vec::new());
        let whole = "the file";
        let table = match text.parse::<Table>() {
            Ok(table) => table,
            Err(error) => {
                let read = Err(wrong(
                    format!("it is not TOML: {}", error.to_string().trim_end()),
                    "correct that line",
                ));
                mistakes.take::<()>(whole, read);
                return Err(mistakes.0);
            }
        };
        mistakes.take(whole, only(&table, &[GOAL, STEP]));
        let goal = mistakes.take(
            whole,
            line(&table, GOAL, "what is true once every step is done"),
        );
        let written = mistakes.take(whole, steps_of(&table)).unwrap_or_default();
        let mut numbered: BTreeMap<&str, usize> = BTreeMap::new();
        for (index, step) in written.iter().enumerate() {
            if let Some(title) = step.get(TITLE).and_then(Value::as_str) {
                numbered.entry(title).or_insert(index);
            }
        }
        let mut steps = Vec::new();
        for (index, step) in written.iter().enumerate() {
            let title = line(step, TITLE, "what the step does");
            let place = match &title {
                Ok(title) => format!("step {}, {title:?}", index + 1),
                Err(_) => format!("step {}", index + 1),
            };
            mistakes.take(&place, only(step, &[TITLE, NEEDS, DONE_WHEN, BY_HAND]));
            let title = mistakes.take(&place, title.and_then(|title| own(title, index, &numbered)));
            let needs = mistakes.take(&place, needs_of(step, index, &numbered));
            let judged = mistakes.take(&place, judged_of(step, checks));
            if let (Some(title), Some(needs), Some(judged)) = (title, needs, judged) {
                steps.push(Step {
                    title,
                    needs,
                    judged,
                });
            }
        }
        match goal {
            Some(goal) if mistakes.0.is_empty() => Ok(Plan { goal, steps }),
            _ => Err(mistakes.0),
        }
    }
}

fn only(table: &Table, known: &[&str]) -> Result<(), Wrong> {
    let unknown: Vec<&str> = table
        .keys()
        .map(String::as_str)
        .filter(|key| !known.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    Err(wrong(
        format!("it has {}, which nothing reads", unknown.join(", ")),
        format!(
            "take it out: only {} are read here, and whether a step is done is worked out and never written down",
            known.join(", ")
        ),
    ))
}

fn line(table: &Table, key: &str, says: &str) -> Result<String, Wrong> {
    let fix = format!("write {key} = \"...\", one line that says {says}");
    match table.get(key) {
        None => Err(wrong(format!("it has no {key}"), fix)),
        Some(Value::String(text)) if !text.trim().is_empty() && !text.contains(['\n', '\r']) => {
            Ok(text.trim().to_owned())
        }
        Some(_) => Err(wrong(format!("its {key} is not one line of text"), fix)),
    }
}

fn steps_of(table: &Table) -> Result<Vec<&Table>, Wrong> {
    table
        .get(STEP)
        .and_then(Value::as_array)
        .and_then(|steps| steps.iter().map(Value::as_table).collect())
        .filter(|steps: &Vec<&Table>| !steps.is_empty())
        .ok_or_else(|| {
            wrong(
                "it has no steps",
                "write each step below a line [[step]], in the order they are done",
            )
        })
}

fn own(title: String, index: usize, numbered: &BTreeMap<&str, usize>) -> Result<String, Wrong> {
    match numbered.get(title.as_str()) {
        Some(first) if *first != index => Err(wrong(
            format!("step {} has the same title", first + 1),
            "give each step a title of its own, since needs names steps by title",
        )),
        _ => Ok(title),
    }
}

fn needs_of(
    step: &Table,
    index: usize,
    numbered: &BTreeMap<&str, usize>,
) -> Result<Vec<usize>, Wrong> {
    let Some(needs) = step.get(NEEDS) else {
        return Ok(Vec::new());
    };
    let titles: Option<Vec<&str>> = needs
        .as_array()
        .and_then(|needs| needs.iter().map(Value::as_str).collect());
    let titles = titles.ok_or_else(|| {
        wrong(
            "its needs is not a list of titles",
            "write needs = [\"TITLE\"] with the titles of earlier steps",
        )
    })?;
    titles
        .into_iter()
        .map(|title| match numbered.get(title) {
            Some(needed) if *needed < index => Ok(*needed),
            Some(needed) if *needed == index => Err(wrong(
                "it needs itself",
                "take its own title out of its needs",
            )),
            Some(needed) => Err(wrong(
                format!(
                    "it needs {title:?}, which comes after it as step {}",
                    needed + 1
                ),
                "put the needed step first, or take it out of needs",
            )),
            None => Err(wrong(
                format!("it needs {title:?}, and no step has that title"),
                "write the title of an earlier step exactly as it stands there",
            )),
        })
        .collect()
}

fn judged_of(step: &Table, checks: &[wf::OperatorCheck]) -> Result<Judged, Wrong> {
    match (step.get(DONE_WHEN), step.get(BY_HAND)) {
        (None, None) => Err(wrong(
            format!("nothing says when it is done: it has neither {DONE_WHEN} nor {BY_HAND}"),
            format!(
                "write {DONE_WHEN} = {DONE_WHEN_FORMS}, or, if only a person can judge it, {BY_HAND_FORMS}"
            ),
        )),
        (Some(_), Some(_)) => Err(wrong(
            format!("it has both {DONE_WHEN} and {BY_HAND}"),
            format!("keep {DONE_WHEN}, and {BY_HAND} only if nothing but a person can judge it"),
        )),
        (Some(done_when), None) => done_when_of(done_when, checks).map(Judged::By),
        (None, Some(by_hand)) => said_of(by_hand).map(Judged::ByHand),
    }
}

fn done_when_of(value: &Value, checks: &[wf::OperatorCheck]) -> Result<DoneWhen, Wrong> {
    let shape = || {
        wrong(
            format!("its {DONE_WHEN} is not one thing to look up"),
            format!("write {DONE_WHEN} = {DONE_WHEN_FORMS}"),
        )
    };
    let table = value
        .as_table()
        .filter(|table| table.len() == 1)
        .ok_or_else(shape)?;
    let (key, value) = table.iter().next().ok_or_else(shape)?;
    let number = || {
        value
            .as_integer()
            .and_then(|number| u64::try_from(number).ok())
            .filter(|number| *number > 0)
            .ok_or_else(|| {
                wrong(
                    format!("its {key} is not the number of an issue or pull request"),
                    format!("write {DONE_WHEN} = {{ {key} = 12 }}, with no # and no quotes"),
                )
            })
    };
    match key.as_str() {
        CHECK => offered(value.as_str().ok_or_else(shape)?, checks).map(DoneWhen::Check),
        CLOSED => number().map(DoneWhen::Closed),
        MERGED => number().map(DoneWhen::Merged),
        PATH => in_the_repository(value.as_str().ok_or_else(shape)?).map(DoneWhen::Path),
        _ => Err(shape()),
    }
}

fn offered(name: &str, checks: &[wf::OperatorCheck]) -> Result<String, Wrong> {
    if let Some(check) = checks.iter().find(|check| check.is_asked_for_by(name)) {
        return match check.runs_for_each_package() && names_no_package(check, name) {
            true => Err(wrong(
                format!("its check {name:?} names no package"),
                format!("write {}", as_written(check)),
            )),
            false => Ok(name.to_owned()),
        };
    }
    let what = format!("this factory offers no check named {name:?}");
    let names: Vec<String> = checks.iter().map(as_written).collect();
    Err(match names.is_empty() {
        true => wrong(what, "offer one with Factory::operator_check"),
        false => wrong(
            what,
            format!(
                "name one of {}, or offer this one with Factory::operator_check",
                names.join(", ")
            ),
        ),
    })
}

fn names_no_package(check: &wf::OperatorCheck, name: &str) -> bool {
    let package = name
        .strip_prefix(&check.run.name)
        .and_then(|rest| rest.strip_prefix(':'))
        .unwrap_or_default();
    package.trim().is_empty() || [PACKAGE_PLACE, DIRECTORY_PLACE].contains(&package)
}

fn as_written(check: &wf::OperatorCheck) -> String {
    let name = check.name_to_ask_for();
    if !check.runs_for_each_package() {
        return name;
    }
    match name.ends_with(DIRECTORY_PLACE) {
        true => format!("{name} with a package's directory in place of {DIRECTORY_PLACE}"),
        false => format!("{name} with a package's name in place of {PACKAGE_PLACE}"),
    }
}

fn in_the_repository(path: &str) -> Result<String, Wrong> {
    let trimmed = path.trim_end_matches('/');
    let plain = Path::new(trimmed)
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    let as_git_writes_it =
        !trimmed.is_empty() && trimmed.split('/').all(|part| !matches!(part, "" | "."));
    match plain && as_git_writes_it {
        true => Ok(trimmed.to_owned()),
        false => Err(wrong(
            format!("its path {path:?} is not one inside the repository"),
            "write it from the repository's top, such as src/lamp.rs, with no leading / or ./ and no ..",
        )),
    }
}

fn said_of(value: &Value) -> Result<Option<Said>, Wrong> {
    let shape = |what: &str| {
        wrong(
            format!("its {BY_HAND} {what}"),
            format!("write {BY_HAND_FORMS}"),
        )
    };
    let table = value
        .as_table()
        .ok_or_else(|| shape("does not say who judged it and when"))?;
    if table.keys().any(|key| key != WHO && key != WHEN) {
        return Err(shape("has more than who and when"));
    }
    match (table.get(WHO), table.get(WHEN)) {
        (None, None) => Ok(None),
        (None, Some(_)) => Err(shape("does not say who judged it")),
        (Some(_), None) => Err(shape("does not say when it was judged")),
        (Some(who), Some(when)) => {
            let who = who
                .as_str()
                .map(str::trim)
                .filter(|who| !who.is_empty() && !who.contains(['\n', '\r']))
                .ok_or_else(|| shape("names nobody as who"))?;
            let when = match when {
                Value::String(when) => when.clone(),
                other => other.to_string(),
            };
            let when: Date = when
                .parse()
                .map_err(|_| shape("has a when that is not a date"))?;
            Ok(Some(Said {
                who: who.to_owned(),
                when,
            }))
        }
    }
}
