use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Context, ensure};
use regex::Regex;
use wf::report::one_line;

use crate::call_failures::{WorkedNext, worked_next};
use crate::calls::{Call, Calls, Session, SessionCalls, StateLog};
use crate::change::HadIt;
use crate::comparison::Period;
use crate::count::FrictionName;
use crate::friction::{Kind, one_per_session_first};
use crate::judged::{Coverage, session_in_words};
use crate::measured::whole_seconds_around;
use crate::offered::{OfferKind, counted};
use crate::offered_commands::offered_and_used;
use crate::opened::Picked;
use crate::sample::{public_call, public_tool};

const SESSIONS_FLAG: &str = "--sessions";
pub const MAX_DRAFTED_EXAMPLES: usize = 3;
const WHOLE_WORK_TREE: &str = ".";
const HIDDEN_PATH: &str = "${before}[path]";
const ABSOLUTE_PATH: &str = r#"(?<before>^|[^\w.~@+/-])(?:(?:file://)?/[^\s/]+/|~/)[^\s`'")\]]*"#;
const FOR_A_PERSON: &str = "**REPLACE THIS LINE:** say what someone can see or run that shows the work is done, and what fails without it.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    name: String,
    picked: Picked,
    sessions_do: &'static str,
    failure: Option<Failure>,
    sessions: usize,
    calls: usize,
    coverage: Coverage,
    over: Period,
    units: Vec<String>,
    examples: Vec<String>,
    used: BTreeMap<OfferKind, BTreeSet<String>>,
    recurring_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub(crate) says: String,
    pub(crate) worked_next: Option<WorkedNext>,
}

impl StateLog {
    pub fn draft(&self, friction: &FrictionName, min_sessions: usize) -> anyhow::Result<Draft> {
        Draft::of(&self.each_session_once()?, friction, min_sessions)
    }
}

impl Draft {
    pub fn of(
        calls: &Calls,
        friction: &FrictionName,
        min_sessions: usize,
    ) -> anyhow::Result<Draft> {
        let name = friction.as_str();
        let found = friction.findings(calls);
        let (shape, behind) = friction.shape_in(&found).with_context(|| {
            format!("no session has the friction {name}: friction list shows every name")
        })?;
        let sessions: BTreeSet<Session> = behind.iter().map(|call| call.session).collect();
        ensure!(
            sessions.len() >= min_sessions,
            "{name} was seen in {}, below the minimum of {min_sessions}: wait until it recurs, or give a lower --min-sessions",
            counted(sessions.len(), "session")
        );
        let logged: HashMap<Session, &SessionCalls> = calls
            .sessions
            .iter()
            .map(|session| (session.session, session))
            .collect();
        let examples: Vec<_> = one_per_session_first(behind, MAX_DRAFTED_EXAMPLES)
            .into_iter()
            .filter_map(|call| Some(public_call(calls, logged.get(&call.session)?, call)))
            .collect();
        let absolute_path = Regex::new(ABSOLUTE_PATH)?;
        let mut times_shown: BTreeMap<&String, usize> = BTreeMap::new();
        for path in examples.iter().flat_map(|example| &example.paths) {
            *times_shown.entry(path).or_default() += 1;
        }
        Ok(Draft {
            name: name.to_owned(),
            picked: calls.picked,
            sessions_do: friction.sessions_do(),
            failure: (found.kind == Kind::CallFailure).then(|| Failure {
                says: shape.to_owned(),
                worked_next: worked_next(calls, behind).map(|next| WorkedNext {
                    call: absolute_path
                        .replace_all(&next.call, HIDDEN_PATH)
                        .into_owned(),
                    ..next
                }),
            }),
            sessions: sessions.len(),
            calls: behind.len(),
            coverage: found.coverage(behind, calls.sessions.len()),
            over: whole_seconds_around(calls)?,
            units: units_in_words(calls, &sessions)?,
            used: used_by(calls, behind),
            recurring_paths: times_shown
                .into_iter()
                .filter(|(path, times)| *times > 1 && *path != WHOLE_WORK_TREE)
                .map(|(path, _)| path.clone())
                .collect(),
            examples: examples.into_iter().map(|example| example.text).collect(),
        })
    }

    pub fn sessions(&self) -> usize {
        self.sessions
    }

    pub fn units(&self) -> usize {
        self.units.len()
    }

    pub(crate) fn examples(&self) -> &[String] {
        &self.examples
    }

    pub(crate) fn failure(&self) -> Option<&Failure> {
        self.failure.as_ref()
    }

    pub fn text(&self) -> String {
        format!("# {}\n\n{}", self.title(), self.body())
    }

    pub fn title(&self) -> String {
        format!("Sessions {} ({})", self.sessions_do, self.name)
    }

    pub fn body(&self) -> String {
        let mut paragraphs = vec![self.situation()];
        if !self.units.is_empty() {
            paragraphs.push(String::from("The units:"));
            paragraphs.push(bullets(&self.units));
        }
        if let Some(failure) = &self.failure {
            paragraphs.push(String::from(
                "What it says, with paths, numbers, ids, times and quoted text taken out:",
            ));
            let next = failure.worked_next.as_ref();
            let said: Vec<String> = std::iter::once(failure.says.clone())
                .chain(next.map(|next| next.human(self.sessions)))
                .collect();
            paragraphs.push(format!("```text\n{}\n```", said.join("\n")));
        }
        paragraphs.push(String::from(
            "Example calls, with only what may be made public:",
        ));
        paragraphs.push(format!("```text\n{}\n```", self.examples.join("\n")));
        paragraphs.push(String::from("**Where**"));
        paragraphs.push(bullets(&self.places()));
        paragraphs.push(String::from("**Done when**"));
        paragraphs.push(bullets(&[self.gone(), String::from(FOR_A_PERSON)]));
        format!("{}\n", paragraphs.join("\n\n"))
    }

    pub(crate) fn situation(&self) -> String {
        let not_judged = self.coverage.sessions_examined - self.coverage.sessions_judged;
        let not_judged = if not_judged == 0 {
            String::new()
        } else {
            format!(" {} could not be judged.", counted(not_judged, "session"))
        };
        format!(
            "{} of {} {}, with {} in {}. The period is {}, by when a session ended.{not_judged}",
            self.sessions,
            counted(self.coverage.sessions_judged, "judged session"),
            self.sessions_do,
            counted(self.calls, "such call"),
            counted(self.units.len(), "unit"),
            self.over,
        )
    }

    fn places(&self) -> Vec<String> {
        let mut places: Vec<String> = self
            .used
            .iter()
            .map(|(kind, names)| format!("{}: {}", kind.as_str(), as_code(names)))
            .collect();
        if !self.recurring_paths.is_empty() {
            places.push(format!(
                "paths in more than one example: {}",
                as_code(&self.recurring_paths)
            ));
        }
        places
    }

    fn gone(&self) -> String {
        let judged = self.coverage.sessions_judged;
        let had_it = HadIt {
            sessions: self.sessions,
            judged,
        };
        let clean = had_it
            .clean_sessions_that_show_it_gone()
            .map_or(judged, |enough| enough.max(judged));
        let picked = match self.picked {
            Picked::Both => String::new(),
            one => format!(" {SESSIONS_FLAG} {one}"),
        };
        format!(
            "`friction compare {} --before {} --after FROM..TO --min-sessions {judged}{picked}`, with the period since the change as FROM..TO, gives the verdict \"gone\": no session had it, over at least {}, so many that it would be unlikely had nothing changed.",
            self.name,
            self.over,
            counted(clean, "judged session")
        )
    }
}

fn units_in_words(calls: &Calls, sessions: &BTreeSet<Session>) -> anyhow::Result<Vec<String>> {
    let absolute_path = Regex::new(ABSOLUTE_PATH)?;
    Ok(calls
        .units_among(sessions)
        .into_iter()
        .map(|unit| {
            let title = calls
                .unit_titles
                .get(&unit)
                .map(|title| one_line(&absolute_path.replace_all(title, HIDDEN_PATH)));
            session_in_words(None, title.as_deref(), Some(unit), None, None)
        })
        .collect())
}

fn used_by(calls: &Calls, behind: &[&Call]) -> BTreeMap<OfferKind, BTreeSet<String>> {
    let mut used: BTreeMap<OfferKind, BTreeSet<String>> = BTreeMap::new();
    for call in behind {
        used.entry(OfferKind::Tool)
            .or_default()
            .insert(public_tool(&call.logged.tool));
        let offered = calls.offers.get(&call.session);
        for (kind, name) in offered
            .into_iter()
            .flat_map(|offered| offered_and_used(calls, offered, call))
        {
            used.entry(kind).or_default().insert(name);
        }
    }
    used
}

fn bullets(items: &[String]) -> String {
    let lines: Vec<String> = items.iter().map(|item| format!("- {item}")).collect();
    lines.join("\n")
}

fn as_code<'a>(names: impl IntoIterator<Item = &'a String>) -> String {
    let names: Vec<String> = names.into_iter().map(|name| format!("`{name}`")).collect();
    names.join(", ")
}
