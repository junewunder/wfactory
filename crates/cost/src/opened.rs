use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::ops::AddAssign;
use std::path::{Path, PathBuf};

use anyhow::Context;
use facts::{Event, OpenedTranscripts, Told, What};
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use serde::Serialize;
use wf::Hand;

use crate::figures::grouped;

const NOTHING_TO_SHOW: &str = "-";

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

    fn in_words(&self) -> [String; 3] {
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Shares {
    pub own: Tokens,
    pub subagents: Tokens,
    pub total: Tokens,
}

impl Shares {
    fn add(&mut self, by_subagent: bool, tokens: Tokens) {
        match by_subagent {
            true => self.subagents += tokens,
            false => self.own += tokens,
        }
        self.total += tokens;
    }

    fn in_words(&self) -> [String; 3] {
        if self.subagents == Tokens::default() {
            return self.total.in_words();
        }
        let [own, subagents, total] =
            [self.own, self.subagents, self.total].map(|tokens| tokens.in_words());
        std::array::from_fn(|at| format!("{} + {} = {}", own[at], subagents[at], total[at]))
    }
}

impl AddAssign for Shares {
    fn add_assign(&mut self, other: Shares) {
        self.own += other.own;
        self.subagents += other.subagents;
        self.total += other.total;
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
    fn beside(&self, counted: &Tokens) -> String {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenedSession {
    pub session: String,
    pub app: OpenedIn,
    pub last_reply: Timestamp,
    pub branches: Vec<String>,
    pub models: Vec<String>,
    #[serde(flatten)]
    pub used: Shares,
    pub apps_own_total: Option<AppsOwnTotal>,
    pub units_taken: BTreeSet<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Week {
    pub from: Date,
    pub sessions: u64,
    #[serde(flatten)]
    pub used: Shares,
    pub sessions_that_took_a_unit: u64,
    pub used_by_sessions_that_took_a_unit: Shares,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenedSessions {
    pub since: Date,
    pub sessions: Vec<OpenedSession>,
    pub weeks: Vec<Week>,
    pub sessions_that_could_not_be_read: usize,
    pub sessions_with_only_replies_of_others: usize,
    pub left_out_on_request: usize,
}

struct Reply {
    id: Option<String>,
    at: Timestamp,
    by_subagent: bool,
    used: Option<facts::Usage>,
    has_its_last_count: bool,
}

impl Reply {
    fn tokens(&self) -> Tokens {
        let used = self.used.clone().unwrap_or_default();
        Tokens::known(&used)
            .filter(|_| self.has_its_last_count)
            .unwrap_or_else(|| Tokens::at_least(&used))
    }
}

struct Reading {
    session: String,
    app: OpenedIn,
    began: Option<Timestamp>,
    branches: Vec<String>,
    models: Vec<String>,
    replies: Vec<Reply>,
    by_id: HashMap<String, usize>,
    apps_own_total: Option<AppsOwnTotal>,
    own_misses_some: bool,
    subagents_miss_some: bool,
}

fn add_new(known: &mut Vec<String>, name: Option<String>) {
    if let Some(name) = name.filter(|name| !known.contains(name)) {
        known.push(name);
    }
}

impl Reading {
    fn of(found: &OpenedTranscripts, app: OpenedIn) -> anyhow::Result<Reading> {
        let mut reading = Reading {
            session: found.session.clone(),
            app,
            began: None,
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

    fn last_reply(&self) -> Option<Timestamp> {
        self.replies.iter().map(|reply| reply.at).max()
    }

    fn sorts_the_maker_of_a_reply_before_its_copies(
        &self,
    ) -> (Option<Timestamp>, Option<Timestamp>, usize) {
        (self.began, self.last_reply(), self.replies.len())
    }

    fn misses_some(&mut self, by_subagent: bool) {
        match by_subagent {
            true => self.subagents_miss_some = true,
            false => self.own_misses_some = true,
        }
    }

    fn take(&mut self, event: Event, of_a_subagent: bool) {
        let by_subagent = of_a_subagent || event.by_subagent;
        self.began = Some(self.began.map_or(event.at, |began| began.min(event.at)));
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

fn monday_of(at: Timestamp) -> anyhow::Result<Date> {
    let day = TimeZone::UTC.to_datetime(at).date();
    let since_monday = i64::from(day.weekday().to_monday_zero_offset());
    Ok(day.checked_sub(since_monday.days())?)
}

struct Counting<'a> {
    since: Date,
    took: &'a HashMap<String, BTreeSet<i64>>,
    counted: HashSet<String>,
    weeks: BTreeMap<Date, Week>,
    sessions: Vec<OpenedSession>,
    unread: usize,
    only_replies_of_others: usize,
}

impl Counting<'_> {
    fn add(&mut self, mut reading: Reading) -> anyhow::Result<()> {
        let Some(last_of_all) = reading.last_reply() else {
            self.unread += usize::from(reading.own_misses_some);
            return Ok(());
        };
        if monday_of(last_of_all)? < self.since {
            self.counted
                .extend(reading.replies.into_iter().filter_map(|reply| reply.id));
            return Ok(());
        }
        reading.replies.retain(|reply| {
            reply
                .id
                .as_ref()
                .is_none_or(|id| self.counted.insert(id.clone()))
        });
        let Some(last_reply) = reading.last_reply() else {
            self.only_replies_of_others += 1;
            return Ok(());
        };
        if monday_of(last_reply)? < self.since {
            return Ok(());
        }
        let mut by_week: BTreeMap<Date, Shares> = BTreeMap::new();
        for reply in &reading.replies {
            by_week
                .entry(monday_of(reply.at)?)
                .or_default()
                .add(reply.by_subagent, reply.tokens());
        }
        let not_seen = Tokens {
            at_least: true,
            ..Tokens::default()
        };
        let units_taken = self.took.get(&reading.session).cloned().unwrap_or_default();
        let mut used = Shares::default();
        for (from, mut in_the_week) in by_week {
            if reading.own_misses_some {
                in_the_week.add(false, not_seen);
            }
            if reading.subagents_miss_some {
                in_the_week.add(true, not_seen);
            }
            used += in_the_week;
            if from < self.since {
                continue;
            }
            let week = self.weeks.entry(from).or_insert(Week {
                from,
                sessions: 0,
                used: Shares::default(),
                sessions_that_took_a_unit: 0,
                used_by_sessions_that_took_a_unit: Shares::default(),
            });
            week.sessions += 1;
            week.used += in_the_week;
            if !units_taken.is_empty() {
                week.sessions_that_took_a_unit += 1;
                week.used_by_sessions_that_took_a_unit += in_the_week;
            }
        }
        self.sessions.push(OpenedSession {
            session: reading.session,
            app: reading.app,
            last_reply,
            branches: reading.branches,
            models: reading.models,
            used,
            apps_own_total: reading.apps_own_total,
            units_taken,
        });
        Ok(())
    }
}

pub fn opened_sessions<S>(
    hand: &Hand<'_, S>,
    since: Timestamp,
    folders: &[PathBuf],
) -> anyhow::Result<OpenedSessions> {
    let since = monday_of(since)?;
    let start = TimeZone::UTC.to_timestamp(since.at(0, 0, 0, 0))?;
    let sessions = facts::Sessions::find(hand, folders)?;
    let of_claude = sessions.opened(Some(start))?;
    let of_codex = sessions.opened_in_codex(Some(start))?;
    let mut read = Vec::new();
    for (app, found) in [
        (OpenedIn::ClaudeCode, of_claude),
        (OpenedIn::Codex, of_codex),
    ] {
        for found in &found {
            read.push(Reading::of(found, app)?);
        }
    }
    read.sort_by_key(Reading::sorts_the_maker_of_a_reply_before_its_copies);
    let took = facts::units_sessions_took(hand.state_dir())?;
    let mut counting = Counting {
        since,
        took: &took,
        counted: HashSet::new(),
        weeks: BTreeMap::new(),
        sessions: Vec::new(),
        unread: 0,
        only_replies_of_others: 0,
    };
    for reading in read {
        counting.add(reading)?;
    }
    counting
        .sessions
        .sort_by_key(|session| std::cmp::Reverse(session.last_reply));
    Ok(OpenedSessions {
        since,
        sessions: counting.sessions,
        weeks: counting.weeks.into_values().rev().collect(),
        sessions_that_could_not_be_read: counting.unread,
        sessions_with_only_replies_of_others: counting.only_replies_of_others,
        left_out_on_request: sessions.opened_left_out_on_request(),
    })
}

fn names(names: &[String]) -> String {
    match names.is_empty() {
        true => String::from("unknown"),
        false => names.join(", "),
    }
}

fn row(session: &OpenedSession) -> Vec<String> {
    let [input, cached, output] = session.used.in_words();
    let took: Vec<String> = session
        .units_taken
        .iter()
        .map(|unit| format!("unit {unit}"))
        .collect();
    vec![
        session.session.clone(),
        session.last_reply.strftime("%Y-%m-%d %H:%M").to_string(),
        names(&session.branches),
        names(&session.models),
        input,
        cached,
        output,
        session.apps_own_total.map_or_else(
            || String::from(NOTHING_TO_SHOW),
            |total| total.beside(&session.used.total),
        ),
        match took.is_empty() {
            true => String::from(NOTHING_TO_SHOW),
            false => took.join(", "),
        },
    ]
}

fn rows_of(week: &Week) -> Vec<Vec<String>> {
    let row = |name: String, sessions: u64, used: &Shares| {
        let [input, cached, output] = used.in_words();
        vec![name, sessions.to_string(), input, cached, output]
    };
    let mut rows = vec![row(week.from.to_string(), week.sessions, &week.used)];
    if week.sessions_that_took_a_unit > 0 {
        rows.push(row(
            String::from("  of which took a unit"),
            week.sessions_that_took_a_unit,
            &week.used_by_sessions_that_took_a_unit,
        ));
    }
    rows
}

impl OpenedSessions {
    pub fn human(&self) -> String {
        let mut words = if self.sessions.is_empty() {
            format!(
                "no session someone opened has a reply since Monday {}: --since AGO looks further back",
                self.since
            )
        } else {
            let header = [
                "SESSION",
                "LAST REPLY (UTC)",
                "BRANCH",
                "MODEL",
                "IN",
                "CACHED",
                "OUT",
                "APP'S OWN TOTAL",
                "TOOK",
            ];
            let mut sessions = vec![header.map(String::from).to_vec()];
            sessions.extend(self.sessions.iter().map(row));
            let header = ["WEEK FROM", "SESSIONS", "IN", "CACHED", "OUT"];
            let mut weeks = vec![header.map(String::from).to_vec()];
            weeks.extend(self.weeks.iter().flat_map(rows_of));
            format!("{}\n\n{}", wf::table(&sessions), wf::table(&weeks))
        };
        for (count, why) in [
            (
                self.sessions_that_could_not_be_read,
                "no line with a reply in them could be read",
            ),
            (
                self.sessions_with_only_replies_of_others,
                "every reply in them is in another session too and counts there",
            ),
            (
                self.left_out_on_request,
                "of any time, they were forgotten on request",
            ),
        ] {
            if count > 0 {
                words.push_str(&format!("\nsessions left out: {count}, {why}"));
            }
        }
        words
    }
}
