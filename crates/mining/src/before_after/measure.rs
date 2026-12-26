use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::str::FromStr;

use anyhow::Context;
use facts::{Ended, Facts, Sessions, Worked};
use recaps::LeftWork;
use wf::Hand;

use super::weigh::{Counts, Measured};
use crate::calls::{Calls, Session, StateLog};
use crate::comparison::parse_friction;
use crate::count::FrictionName;
use crate::offers::once_each;
use crate::opened::Picked;

const UNCHECKED_LAST_EDITS: &str = "unchecked-last-edits";
const CALLS_BEFORE_FIRST_EDIT: &str = "calls-before-first-edit";
const TOKENS: &str = "tokens";

#[derive(Debug, Clone)]
pub enum Measure {
    UncheckedLastEdits,
    CallsBeforeFirstEdit,
    Tokens,
    Friction(FrictionName),
}

pub struct Known<'a> {
    every: &'a [Facts],
    left: &'a BTreeMap<String, LeftWork>,
    worked: BTreeMap<String, Worked>,
    calls: Option<Calls>,
    ids: HashMap<Session, String>,
}

impl FromStr for Measure {
    type Err = String;

    fn from_str(text: &str) -> Result<Measure, String> {
        match text {
            UNCHECKED_LAST_EDITS => Ok(Measure::UncheckedLastEdits),
            CALLS_BEFORE_FIRST_EDIT => Ok(Measure::CallsBeforeFirstEdit),
            TOKENS => Ok(Measure::Tokens),
            name if name.contains(':') => parse_friction(name).map(Measure::Friction),
            _ => Err(format!(
                "{text:?} is no measure: give {UNCHECKED_LAST_EDITS}, {CALLS_BEFORE_FIRST_EDIT}, {TOKENS}, or the name friction list gives a friction, such as detour:sleep-poll"
            )),
        }
    }
}

impl Measure {
    pub fn name(&self) -> &str {
        match self {
            Measure::UncheckedLastEdits => UNCHECKED_LAST_EDITS,
            Measure::CallsBeforeFirstEdit => CALLS_BEFORE_FIRST_EDIT,
            Measure::Tokens => TOKENS,
            Measure::Friction(name) => name.as_str(),
        }
    }

    pub fn counts(&self) -> Counts {
        match self {
            Measure::UncheckedLastEdits | Measure::Friction(_) => Counts::SessionsWithIt,
            Measure::CallsBeforeFirstEdit | Measure::Tokens => Counts::MedianOfASession,
        }
    }

    fn reads_transcripts(&self) -> bool {
        matches!(self, Measure::CallsBeforeFirstEdit | Measure::Tokens)
    }
}

fn as_a_value(had_it: bool) -> f64 {
    f64::from(u8::from(had_it))
}

fn calls_before_the_first_edit(facts: &Facts, worked: &Worked) -> Measured {
    if facts.calls.is_none() || facts.edits.is_none() {
        return Err(String::from("wf does not understand its calls or edits"));
    }
    worked
        .calls_before_the_first_edit
        .map(|calls| calls as f64)
        .ok_or_else(|| String::from("it made no edit"))
}

fn tokens(facts: &Facts, worked: &Worked) -> Measured {
    if facts.ended == Some(Ended::StillOpen) {
        return Err(String::from(
            "it still works, or was cut off in the middle of a turn",
        ));
    }
    worked
        .tokens
        .map(|tokens| tokens as f64)
        .ok_or_else(|| String::from("its transcript does not say all the tokens it used"))
}

impl<'a> Known<'a> {
    pub fn of(
        hand: &Hand<'_, ()>,
        sessions: &Sessions,
        every: &'a [Facts],
        left: &'a BTreeMap<String, LeftWork>,
        measures: &[Measure],
    ) -> anyhow::Result<Known<'a>> {
        let mut known = Known {
            every,
            left,
            worked: BTreeMap::new(),
            calls: None,
            ids: HashMap::new(),
        };
        if measures.iter().any(Measure::reads_transcripts) {
            let ids: BTreeSet<&str> = every.iter().map(|facts| facts.session.as_str()).collect();
            known.worked = sessions.worked(&ids)?;
        }
        if measures
            .iter()
            .any(|measure| matches!(measure, Measure::Friction(_)))
        {
            let owner_jobs: Vec<String> = hand
                .owner_jobs()
                .iter()
                .map(|job| job.name.clone())
                .collect();
            let calls = StateLog::open(hand.state_dir())?.calls_picked(
                Picked::Both,
                &sessions.opened(None)?,
                None,
                &owner_jobs,
            )?;
            known.ids = once_each(&calls.sessions)
                .filter_map(|logged| {
                    let session = logged.session;
                    let opened = calls.opened.get(&session).map(|opened| opened.id.as_str());
                    let id = opened.or_else(|| sessions.session_of_job(session.key.job()?))?;
                    Some((session, id.to_owned()))
                })
                .collect();
            known.calls = Some(calls);
        }
        Ok(known)
    }

    pub fn by_session(&self, measure: &Measure) -> anyhow::Result<BTreeMap<String, Measured>> {
        if let Measure::Friction(name) = measure {
            return self.had(name);
        }
        Ok(self
            .every
            .iter()
            .map(|facts| (facts.session.clone(), self.of_one(facts, measure)))
            .collect())
    }

    fn of_one(&self, facts: &Facts, measure: &Measure) -> Measured {
        if matches!(measure, Measure::UncheckedLastEdits) {
            return match self.left.get(&facts.session) {
                Some(left) => left.unchecked.map(as_a_value).map_err(str::to_owned),
                None => Err(String::from("nothing is known of its last edit")),
            };
        }
        let worked = self
            .worked
            .get(&facts.session)
            .ok_or_else(|| String::from("its transcript is gone or in a folder not given"))?;
        if worked.lines_not_read > 0 {
            return Err(String::from("lines of its transcript could not be read"));
        }
        match measure {
            Measure::Tokens => tokens(facts, worked),
            _ => calls_before_the_first_edit(facts, worked),
        }
    }

    fn had(&self, name: &FrictionName) -> anyhow::Result<BTreeMap<String, Measured>> {
        let calls = self
            .calls
            .as_ref()
            .context("a friction is measured in the calls of sessions")?;
        let found = name.findings(calls);
        let (_, behind) = name.shape_in(&found).with_context(|| {
            format!(
                "no session has {}: friction list shows every name",
                name.as_str()
            )
        })?;
        let with_it: BTreeSet<Session> = behind.iter().map(|call| call.session).collect();
        let not_judged = found.not_judged(&with_it);
        let mut had: BTreeMap<String, Measured> = self
            .every
            .iter()
            .map(|facts| {
                let why = String::from("neither the log nor a transcript gives its calls");
                (facts.session.clone(), Err(why))
            })
            .collect();
        let mut seen = BTreeSet::new();
        for (session, id) in &self.ids {
            let Some(so_far) = had.get_mut(id) else {
                continue;
            };
            let is_its_first_run = seen.insert(id.as_str());
            let this_run = match not_judged.get(session) {
                Some(why) => Err(why.human()),
                None => Ok(as_a_value(with_it.contains(session))),
            };
            let is_settled = *so_far == Ok(as_a_value(true));
            if is_its_first_run || this_run == Ok(as_a_value(true)) {
                *so_far = this_run;
            } else if !is_settled && let (Ok(_), Err(why)) = (&*so_far, this_run) {
                *so_far = Err(why);
            }
        }
        Ok(had)
    }
}
