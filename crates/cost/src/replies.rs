use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::ops::AddAssign;
use std::path::Path;

use anyhow::Context;
use facts::{Event, OpenedTranscripts, RepliesMade, Told, What};
use jiff::Timestamp;
use serde::Serialize;

use crate::figures::grouped;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OpenedIn {
    ClaudeCode,
    Codex,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Tokens {
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    pub at_least: bool,
}

impl Tokens {
    fn known(used: &facts::Usage) -> Option<Tokens> {
        Some(Tokens {
            input_tokens: used
                .input_tokens?
                .saturating_add(used.cache_creation_input_tokens?),
            cached_input_tokens: used.cache_read_input_tokens?,
            output_tokens: used.output_tokens?,
            at_least: false,
        })
    }

    fn at_least(used: &facts::Usage) -> Tokens {
        Tokens {
            input_tokens: used
                .input_tokens
                .unwrap_or_default()
                .saturating_add(used.cache_creation_input_tokens.unwrap_or_default()),
            cached_input_tokens: used.cache_read_input_tokens.unwrap_or_default(),
            output_tokens: used.output_tokens.unwrap_or_default(),
            at_least: true,
        }
    }

    fn each(&self) -> [u64; 3] {
        [
            self.input_tokens,
            self.cached_input_tokens,
            self.output_tokens,
        ]
    }

    pub(crate) fn sum(&self) -> u64 {
        self.each().into_iter().fold(0, u64::saturating_add)
    }

    pub(crate) fn in_words(&self) -> [String; 3] {
        self.each().map(|tokens| match self.at_least {
            true => format!("at least {}", grouped(tokens)),
            false => grouped(tokens),
        })
    }
}

impl AddAssign for Tokens {
    fn add_assign(&mut self, other: Tokens) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.cached_input_tokens = self
            .cached_input_tokens
            .saturating_add(other.cached_input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.at_least = self.at_least || other.at_least;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AppsOwnTotal {
    pub input_tokens: u64,
    pub cached_input_tokens: u64,
    pub output_tokens: u64,
    pub is_older_than_the_last_reply: bool,
}

impl AppsOwnTotal {
    pub(crate) fn beside(&self, counted: &Tokens) -> String {
        if self.is_older_than_the_last_reply {
            return String::from("older than the last reply");
        }
        let apps = [
            self.input_tokens,
            self.cached_input_tokens,
            self.output_tokens,
        ];
        let differs: Vec<String> = apps
            .into_iter()
            .zip(counted.each())
            .zip(["in", "cached", "out"])
            .filter(|((apps, counted), _)| apps != counted)
            .map(|((apps, counted), name)| {
                let more = if apps > counted { "more" } else { "fewer" };
                format!("{} {more} {name}", grouped(apps.abs_diff(counted)))
            })
            .collect();
        match differs.is_empty() {
            true => String::from("the same"),
            false => differs.join(", "),
        }
    }
}

pub(crate) struct Reply {
    pub(crate) id: Option<String>,
    pub(crate) at: Timestamp,
    pub(crate) by_subagent: bool,
    used: Option<facts::Usage>,
    has_its_last_count: bool,
}

impl Reply {
    pub(crate) fn tokens(&self) -> Tokens {
        let used = self.used.clone().unwrap_or_default();
        Tokens::known(&used)
            .filter(|_| self.has_its_last_count)
            .unwrap_or_else(|| Tokens::at_least(&used))
    }
}

pub(crate) struct Reading {
    pub(crate) session: String,
    pub(crate) app: OpenedIn,
    made: RepliesMade,
    pub(crate) branches: Vec<String>,
    pub(crate) models: Vec<String>,
    pub(crate) replies: Vec<Reply>,
    by_id: HashMap<String, usize>,
    pub(crate) apps_own_total: Option<AppsOwnTotal>,
    pub(crate) own_misses_some: bool,
    pub(crate) subagents_miss_some: bool,
}

fn add_new(known: &mut Vec<String>, name: Option<String>) {
    if let Some(name) = name.filter(|name| !known.contains(name)) {
        known.push(name);
    }
}

impl Reading {
    pub(crate) fn of(found: &OpenedTranscripts, app: OpenedIn) -> anyhow::Result<Reading> {
        let mut reading = Reading {
            session: found.session.clone(),
            app,
            made: RepliesMade::default(),
            branches: Vec::new(),
            models: Vec::new(),
            replies: Vec::new(),
            by_id: HashMap::new(),
            apps_own_total: None,
            own_misses_some: false,
            subagents_miss_some: false,
        };
        for path in found.files() {
            reading
                .add(path, path != found.own)
                .with_context(|| format!("cannot read the transcript {}", path.display()))?;
        }
        Ok(reading)
    }

    fn add(&mut self, path: &Path, of_a_subagent: bool) -> anyhow::Result<()> {
        let lines = BufReader::new(File::open(path)?);
        let broken_lines = match self.app {
            OpenedIn::ClaudeCode => facts::read_with_the_apps_totals(lines, |told| match told {
                Told::Event(event) => self.take(*event, of_a_subagent),
                Told::AppsOwnTotal(used) if !of_a_subagent => {
                    self.apps_own_total = Tokens::known(&used).map(|total| AppsOwnTotal {
                        input_tokens: total.input_tokens,
                        cached_input_tokens: total.cached_input_tokens,
                        output_tokens: total.output_tokens,
                        is_older_than_the_last_reply: false,
                    });
                }
                Told::AppsOwnTotal(_) => {}
            })?,
            OpenedIn::Codex => {
                facts::codex::read(lines, |event| self.take(event, of_a_subagent))?.broken_lines
            }
        };
        if broken_lines > 0 {
            self.misses_some(of_a_subagent);
        }
        Ok(())
    }

    pub(crate) fn last_reply(&self) -> Option<Timestamp> {
        self.replies.iter().map(|reply| reply.at).max()
    }

    pub(crate) fn sorts_the_maker_of_a_reply_before_its_copies(
        &self,
    ) -> (Option<Timestamp>, Option<Timestamp>, usize) {
        self.made.sorts_the_maker_before_its_copies()
    }

    pub(crate) fn keep_only_replies_not_yet_in(
        &mut self,
        counted: &mut HashSet<String>,
    ) -> HashSet<String> {
        let copied = self.replies.extract_if(.., |reply| {
            (reply.id.as_ref()).is_some_and(|id| !counted.insert(id.clone()))
        });
        copied.filter_map(|reply| reply.id).collect()
    }

    fn misses_some(&mut self, by_subagent: bool) {
        match by_subagent {
            true => self.subagents_miss_some = true,
            false => self.own_misses_some = true,
        }
    }

    fn take(&mut self, event: Event, of_a_subagent: bool) {
        let by_subagent = of_a_subagent || event.by_subagent;
        self.made.see(&event);
        if event.is_copied_from_another_session {
            return;
        }
        match event.what {
            What::Tokens {
                reply,
                model,
                used,
                is_its_last_count,
            } => {
                add_new(&mut self.models, model);
                if !by_subagent {
                    add_new(&mut self.branches, event.branch);
                }
                if let Some(total) = self.apps_own_total.as_mut().filter(|_| !of_a_subagent) {
                    total.is_older_than_the_last_reply = true;
                }
                self.count(Reply {
                    id: reply,
                    at: event.at,
                    by_subagent,
                    used,
                    has_its_last_count: is_its_last_count,
                });
            }
            What::Interruption if self.app == OpenedIn::Codex => self.misses_some(by_subagent),
            _ => {}
        }
    }

    fn count(&mut self, reply: Reply) {
        let known = reply
            .id
            .as_ref()
            .and_then(|id| self.by_id.get(id))
            .and_then(|at| self.replies.get_mut(*at));
        if let Some(known) = known {
            known.at = reply.at;
            known.used = reply.used.or(known.used.take());
            known.has_its_last_count |= reply.has_its_last_count;
            return;
        }
        if let Some(id) = &reply.id {
            self.by_id.insert(id.clone(), self.replies.len());
        }
        self.replies.push(reply);
    }
}
