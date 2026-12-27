use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;
use logdb::{EventRow, Filter, Reader};
use secrets::Secrets;
use serde::Serialize;
use serde_json::Value;

use super::FIRED_WITHIN;
use crate::factory::Factory;
use crate::guard::packs::{InForce, Way};
use crate::guard::ways::{self, Ended};
use crate::guard::{Answer, BROKE_EVENT, FIRED_EVENT, WATCHED_CALL_ENDED_EVENT};
use crate::log_path;
use crate::output::Render;
use crate::report::one_line;
use crate::up::local_time;

const MOST_EXAMPLES: usize = 5;

#[derive(Serialize)]
pub struct GuardsWatched {
    guards: Vec<GuardWatched>,
    pub ended_by_the_code: Vec<Ended>,
}

#[derive(Serialize)]
struct GuardWatched {
    guard: String,
    set_on_this_machine: bool,
    would_have_stopped: Counted,
    would_have_warned_about: Counted,
    broke_on: usize,
    examples: Vec<Example>,
}

#[derive(Debug, Default, Serialize)]
struct Counted {
    calls: usize,
    sessions: usize,
    succeeded: usize,
    failed: usize,
    refused_by_another: usize,
    end_not_recorded: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum End {
    Succeeded,
    Failed,
    RefusedByAnother,
    NotRecorded,
}

#[derive(Debug, Serialize)]
struct Example {
    session: String,
    at: Timestamp,
    end: End,
    call: Option<String>,
}

struct WatchedCall {
    session: String,
    at: Timestamp,
    end: End,
    call: Option<String>,
    is_stopped: bool,
}

#[derive(Default)]
struct Logged {
    calls: BTreeMap<String, Vec<WatchedCall>>,
    broke_on: HashMap<String, usize>,
}

impl End {
    fn in_words(self) -> &'static str {
        match self {
            End::Succeeded => "succeeded",
            End::Failed => "failed",
            End::RefusedByAnother => "refused by another",
            End::NotRecorded => "end not recorded",
        }
    }
}

impl Counted {
    fn of<'a>(calls: impl Iterator<Item = &'a WatchedCall>) -> Counted {
        let mut counted = Counted::default();
        let mut sessions = BTreeSet::new();
        for call in calls {
            counted.calls += 1;
            sessions.insert(&call.session);
            *match call.end {
                End::Succeeded => &mut counted.succeeded,
                End::Failed => &mut counted.failed,
                End::RefusedByAnother => &mut counted.refused_by_another,
                End::NotRecorded => &mut counted.end_not_recorded,
            } += 1;
        }
        counted.sessions = sessions.len();
        counted
    }

    fn in_words(&self) -> String {
        let counted = format!(
            "{} in {}",
            how_many(self.calls, "call"),
            how_many(self.sessions, "session")
        );
        let ends = [
            (self.succeeded, "succeeded"),
            (self.failed, "failed"),
            (self.refused_by_another, "refused by another guard or hook"),
            (self.end_not_recorded, "with no end recorded"),
        ];
        let ends: Vec<String> = ends
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, end)| format!("{count} {end}"))
            .collect();
        if ends.is_empty() {
            counted
        } else {
            format!("{counted}: {}", ends.join(", "))
        }
    }
}

fn how_many(count: usize, what: &str) -> String {
    match count {
        1 => format!("1 {what}"),
        _ => format!("{count} {what}s"),
    }
}

impl GuardWatched {
    fn of(
        InForce { guard, .. }: &InForce,
        set_on_this_machine: bool,
        logged: &mut Logged,
        secrets: &Secrets,
    ) -> GuardWatched {
        let mut calls = logged.calls.remove(&guard.name).unwrap_or_default();
        calls.sort_by_key(|call| Reverse(call.at));
        let counts = |stopped: bool| {
            let counted = calls.iter().filter(|call| call.is_stopped == stopped);
            Counted::of(counted)
        };
        GuardWatched {
            guard: guard.name.clone(),
            set_on_this_machine,
            would_have_stopped: counts(true),
            would_have_warned_about: counts(false),
            broke_on: logged
                .broke_on
                .get(&guard.name)
                .copied()
                .unwrap_or_default(),
            examples: examples(&calls, secrets),
        }
    }

    fn lines(&self) -> String {
        let by = if self.set_on_this_machine {
            "guards watch on this machine"
        } else {
            "the factory"
        };
        let mut lines = vec![
            format!("{}, set to watch by {by}", self.guard),
            format!(
                "  would have stopped {}",
                self.would_have_stopped.in_words()
            ),
        ];
        if self.would_have_warned_about.calls > 0 {
            lines.push(format!(
                "  would have warned about {}",
                self.would_have_warned_about.in_words()
            ));
        }
        if self.broke_on > 0 {
            lines.push(format!(
                "  broke on {}, so what it would have done there is not known",
                how_many(self.broke_on, "call")
            ));
        }
        lines.extend(self.examples.iter().map(|example| {
            let call = example.call.as_deref().map_or_else(
                || String::from("a call of a session forgotten on request, or of another tool"),
                one_line,
            );
            format!(
                "    {}, session {}, {}: {call}",
                local_time(example.at),
                example.session,
                example.end.in_words()
            )
        }));
        lines.join("\n")
    }
}

fn examples(newest_first: &[WatchedCall], secrets: &Secrets) -> Vec<Example> {
    let mut seen = HashSet::new();
    let (first, again): (Vec<&WatchedCall>, Vec<&WatchedCall>) = newest_first
        .iter()
        .partition(|call| seen.insert(&call.call));
    let (stopped, warned): (Vec<&WatchedCall>, Vec<&WatchedCall>) = first
        .into_iter()
        .chain(again)
        .partition(|call| call.is_stopped);
    stopped
        .into_iter()
        .chain(warned)
        .take(MOST_EXAMPLES)
        .map(|call| Example {
            session: call.session.clone(),
            at: call.at,
            end: call.end,
            call: call.call.as_deref().map(|call| secrets.hide(call)),
        })
        .collect()
}

fn in_words(ended: &Ended) -> String {
    let then = match ended.changed_to {
        Some(way) => format!("then changed it to {way}"),
        None => String::from("then dropped it"),
    };
    let why = if ended.why.is_empty() {
        String::new()
    } else {
        format!(": {}", ended.why)
    };
    format!(
        "{} is no longer set to {} on this machine. The factory's code had it {} when that was set, and {then}. Set on {} by {}{why}",
        ended.guard,
        ended.was,
        ended.code_said,
        local_time(ended.at),
        tracker::actor_in_words(&ended.by),
    )
}

impl Render for GuardsWatched {
    fn human(&self) -> String {
        let mut parts: Vec<String> = self.ended_by_the_code.iter().map(in_words).collect();
        if self.guards.is_empty() {
            parts.push(String::from(
                "No guard only watches: guards watch NAME sets one to on this machine, and Factory::watches_guard in the factory's code.",
            ));
        } else {
            parts.push(String::from("In the last 30 days:"));
        }
        parts.extend(self.guards.iter().map(GuardWatched::lines));
        parts.join("\n\n")
    }
}

impl Logged {
    fn read(state_dir: &Path, now: Timestamp) -> anyhow::Result<Logged> {
        let log = log_path(state_dir);
        if !log.exists() {
            return Ok(Logged::default());
        }
        let since = now.checked_sub(FIRED_WITHIN)?;
        let unread = || format!("cannot read the log at {}", log.display());
        let reader = Reader::open(&log, None).with_context(unread)?;
        let events = |name: &str| {
            reader
                .events(&Filter {
                    name: Some(name.to_owned()),
                    since_micros: Some(since.as_microsecond()),
                    limit: u32::MAX,
                    ..Filter::default()
                })
                .with_context(unread)
        };
        let ends: HashMap<String, End> = events(WATCHED_CALL_ENDED_EVENT)?
            .iter()
            .filter_map(|row| {
                let end = match row.fields["ended"].as_str()? {
                    "succeeded" => End::Succeeded,
                    "failed" => End::Failed,
                    _ => End::NotRecorded,
                };
                Some((text(&row.fields, "watched")?, end))
            })
            .collect();
        let mut logged = Logged::default();
        let mut counted = HashSet::new();
        for row in events(FIRED_EVENT)?.iter().filter(|row| is_watching(row)) {
            let fields = &row.fields;
            let (Some(guard), Some(watched)) = (text(fields, "guard"), text(fields, "watched"))
            else {
                continue;
            };
            if !counted.insert((guard.clone(), watched.clone())) {
                continue;
            }
            let end = if fields["refused_by_another"] == true {
                End::RefusedByAnother
            } else {
                ends.get(&watched).copied().unwrap_or(End::NotRecorded)
            };
            let warns: &str = Answer::Warn.into();
            logged.calls.entry(guard).or_default().push(WatchedCall {
                session: text(fields, "session").unwrap_or_default(),
                at: Timestamp::from_microsecond(row.at_micros)?,
                end,
                call: text(fields, "call"),
                is_stopped: fields["answer"] != warns,
            });
        }
        for row in events(BROKE_EVENT)?.iter().filter(|row| is_watching(row)) {
            if let Some(guard) = text(&row.fields, "guard") {
                *logged.broke_on.entry(guard).or_default() += 1;
            }
        }
        Ok(logged)
    }
}

fn is_watching(row: &EventRow) -> bool {
    row.fields["watching"] == true
}

fn text(fields: &Value, name: &str) -> Option<String> {
    fields[name].as_str().map(str::to_owned)
}

impl Factory {
    pub(super) fn guards_watched(
        &self,
        state_dir: &Path,
        now: Timestamp,
    ) -> anyhow::Result<GuardsWatched> {
        let here = ways::looked_at(&self.guards, state_dir, now)?;
        let mut logged = Logged::read(state_dir, now)?;
        let top = crate::logging::toplevel_by_files_or_git();
        let secrets = lane::secrets_near(top.as_deref());
        let mut named = HashSet::new();
        let guards = self
            .guards
            .to_judge(&here)
            .filter(|held| held.way == Way::Watching && named.insert(held.guard.name.clone()))
            .map(|held| {
                let set_here = self.is_set_here(&held.guard, &here);
                GuardWatched::of(&held, set_here, &mut logged, &secrets)
            })
            .collect();
        Ok(GuardsWatched {
            guards,
            ended_by_the_code: here.ended(),
        })
    }
}
