use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::bail;
use facts::past::{
    CutShort, End, Known, Logged, Of, PastCall, PastSession, checkouts_then, each_session, known,
};
use jiff::{SignedDuration, Timestamp};
use secrets::Secrets;
use serde::Serialize;
use serde_json::{Value, json};
use wf::Hand;
use wf::guard::CheckoutsThen;
use wf::hook::{Event, Step};
use wf::report::one_line;
use wf::report::shell::files_written;

use super::ignored::{Ignored, Named};
use super::{SOMETHING_IS_WRONG, named, shown, with};
use crate::checkout::{InCheckout, in_checkout, tree_around};
use crate::cues::ran::{Below, by_a_past_command};
use crate::cues::{self, Files, Heard, Judged, Read, Started, Typed};
use crate::guide::Guide;

const MOST_EXAMPLES: usize = 3;
pub const FAILURES_ARE_NOT_KEPT: &str =
    "its failed is not tried: what a failed check printed is not kept with a past session";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum When {
    Call,
    Request,
    Finish,
}

pub struct Moment {
    heard: Heard,
    when: When,
    call: usize,
    by_a_subagent: bool,
    at: Option<Timestamp>,
}

struct Came {
    session: String,
    step: Option<Step>,
    when: When,
    call: usize,
    by_a_subagent: bool,
    at: Option<Timestamp>,
    matched: String,
}

struct Tally<'g> {
    guide: &'g Guide,
    came: Vec<Came>,
    others: usize,
    not_read: usize,
}

#[derive(Default)]
struct Sessions {
    opened: usize,
    of_lanes: usize,
    cut_short: usize,
    forgotten: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Mark {
    ToMoreThanHalf,
    ToNone,
}

pub fn show(name: Option<&str>, since: SignedDuration, hand: &Hand<'_>) -> anyhow::Result<()> {
    let root = hand.root()?;
    let InCheckout { guides, faults } = in_checkout(root)?;
    let since = wf::since_micros(hand.now(), Some(since))?
        .map(Timestamp::from_microsecond)
        .transpose()?;
    let mut tallies: Vec<Tally<'_>> = those_named(name, &guides)?
        .into_iter()
        .map(Tally::of)
        .collect();
    let logged = Logged::read(hand.state_dir())?;
    let mut past = Past::of(hand, &logged)?;
    let mut sessions = Sessions::default();
    sessions.forgotten = each_session(hand, &logged, since, |session| {
        match session.of {
            Of::SomeoneOpened => sessions.opened += 1,
            Of::ALane => sessions.of_lanes += 1,
            Of::AReviewer => return Ok(()),
        }
        sessions.cut_short += session.cut_short.len();
        let moments = past.moments_of(&session)?;
        for tally in &mut tallies {
            tally.count(&session, &moments);
        }
        Ok(())
    })?;
    let secrets = lane::secrets_near([root]);
    let mut human = vec![sessions.in_words()];
    human.extend(tallies.iter().map(|tally| tally.in_words(&secrets)));
    if !faults.is_empty() {
        human.push(SOMETHING_IS_WRONG.to_owned());
    }
    let guides: Vec<Value> = tallies.iter().map(|tally| tally.json(&secrets)).collect();
    hand.show(
        &human.join("\n"),
        &json!({
            "sessions_opened": sessions.opened,
            "sessions_of_lanes": sessions.of_lanes,
            "sessions_forgotten_on_request": sessions.forgotten,
            "calls_cut_short": sessions.cut_short,
            "guides": guides,
            "faults": faults,
        }),
    )
}

fn those_named<'g>(name: Option<&str>, guides: &'g [Guide]) -> anyhow::Result<Vec<&'g Guide>> {
    let asked: Vec<&Guide> = guides
        .iter()
        .filter(|guide| name.is_none_or(|name| guide.name == name))
        .collect();
    if let (Some(name), true) = (name, asked.is_empty()) {
        let names: BTreeSet<&str> = guides.iter().map(|guide| guide.name.as_str()).collect();
        let names: Vec<&str> = names.into_iter().collect();
        bail!(
            "this checkout has no whole guide {name}, only {}: guides check says what is wrong with the others",
            if names.is_empty() {
                String::from("none")
            } else {
                names.join(", ")
            }
        );
    }
    Ok(asked)
}

pub struct Past<'r> {
    root: &'r Path,
    checkouts: CheckoutsThen,
    ignored: Ignored,
    files: Files,
}

pub struct Act {
    pub at: Option<Timestamp>,
    pub changed: Vec<PathBuf>,
    pub started: Vec<Started>,
}

impl<'r> Past<'r> {
    pub fn of(hand: &'r Hand<'_>, logged: &Logged) -> anyhow::Result<Past<'r>> {
        let root = hand.root()?;
        let tree = tree_around(root)?;
        Ok(Past {
            root,
            files: Files::as_they_stand(tree.folder()),
            checkouts: checkouts_then(hand, logged)?,
            ignored: Ignored::by(tree),
        })
    }

    fn done_in(&mut self, session: &PastSession) -> anyhow::Result<Vec<Vec<Did>>> {
        let did: Vec<Vec<Did>> = session
            .calls
            .iter()
            .map(|past| {
                past.asked_as
                    .iter()
                    .flat_map(|event| {
                        done_at(event, past, is_a_lanes(session), &self.checkouts, self.root)
                    })
                    .collect()
            })
            .collect();
        self.ignored
            .look_up(did.iter().flatten().flat_map(Did::named_by_a_command))?;
        Ok(did)
    }

    pub fn moments_of(&mut self, session: &PastSession) -> anyhow::Result<Vec<Moment>> {
        let did = self.done_in(session)?;
        Ok(moments_of(session, did, &self.ignored, &self.files))
    }

    pub fn acts_of(&mut self, session: &PastSession) -> anyhow::Result<Vec<Act>> {
        let did = self.done_in(session)?;
        Ok(session
            .calls
            .iter()
            .zip(did)
            .flat_map(|(past, did)| did.into_iter().map(|did| (past.at, did)))
            .map(|(at, did)| {
                let (_, changed, heard) =
                    did.heard(is_a_lanes(session), &self.ignored, &self.files);
                let started = match heard {
                    Heard::Command { started, .. } => started,
                    Heard::Edit { .. }
                    | Heard::Read(_)
                    | Heard::Request(_)
                    | Heard::Finish { .. } => Vec::new(),
                };
                Act {
                    at,
                    changed,
                    started,
                }
            })
            .collect())
    }
}

impl Moment {
    pub fn at_if_it_calls_for(&self, guide: &Guide) -> Option<Timestamp> {
        match cues::judge(guide, &self.heard) {
            Judged::Calls { .. } => self.at,
            Judged::DoesNot(_) | Judged::HasNoSuchCue => None,
        }
    }
}

pub fn may_come_to(session: &PastSession, guide: &Guide) -> bool {
    session.of == Of::SomeoneOpened || cues::reaches_a_lane(guide)
}

fn is_a_lanes(session: &PastSession) -> bool {
    session.of != Of::SomeoneOpened
}

fn moments_of(
    session: &PastSession,
    did: Vec<Vec<Did>>,
    ignored: &Ignored,
    files: &Files,
) -> Vec<Moment> {
    let in_a_lane = is_a_lanes(session);
    let mut moments = Vec::new();
    let mut requests = session.requests.iter().peekable();
    let mut calls_of: HashMap<Option<&str>, usize> = HashMap::new();
    let mut edited: HashSet<PathBuf> = HashSet::new();
    let mut changed: BTreeMap<PathBuf, BTreeSet<PathBuf>> = BTreeMap::new();
    let mut did = did.into_iter();
    for nth in 0..=session.calls.len() {
        while let Some(request) = requests.next_if(|request| request.calls_before <= nth) {
            moments.push(Moment {
                heard: Heard::Request(Typed::read(&request.typed)),
                when: When::Request,
                call: calls_of.get(&None).copied().unwrap_or_default() + 1,
                by_a_subagent: false,
                at: Some(request.at),
            });
        }
        let Some(past) = session.calls.get(nth) else {
            break;
        };
        let subagent = past
            .asked_as
            .first()
            .and_then(|event| event.subagent.as_deref());
        let call = calls_of.entry(subagent).or_default();
        *call += 1;
        for did in did.next().unwrap_or_default() {
            let (top, paths, heard) = did.heard(in_a_lane, ignored, files);
            if !paths.is_empty() {
                changed.entry(top).or_default().extend(paths);
            }
            if let Heard::Edit { path, .. } = &heard
                && !edited.insert(path.clone())
            {
                continue;
            }
            moments.push(Moment {
                heard,
                when: When::Call,
                call: *call,
                by_a_subagent: subagent.is_some(),
                at: past.at,
            });
        }
    }
    let everywhere: Vec<PathBuf> = changed.values().flatten().cloned().collect();
    moments.extend(changed.into_values().map(|its| Moment {
        heard: Heard::Finish {
            changed: its.into_iter().collect(),
            everywhere: everywhere.clone(),
        },
        when: When::Finish,
        call: calls_of.get(&None).copied().unwrap_or_default(),
        by_a_subagent: false,
        at: session.calls.iter().filter_map(|call| call.at).max(),
    }));
    moments
}

enum Did {
    Edited {
        top: PathBuf,
        path: PathBuf,
    },
    Ran {
        command: String,
        top: PathBuf,
        named: Vec<Named>,
        started: Vec<Started>,
        read: Vec<Read>,
    },
    Read(Read),
}

impl Did {
    fn named_by_a_command(&self) -> &[Named] {
        match self {
            Did::Edited { .. } | Did::Read(_) => &[],
            Did::Ran { named, .. } => named,
        }
    }

    fn heard(
        self,
        in_a_lane: bool,
        ignored: &Ignored,
        files: &Files,
    ) -> (PathBuf, Vec<PathBuf>, Heard) {
        match self {
            Did::Edited { top, path } => {
                let files = files.clone();
                (top, vec![path.clone()], Heard::Edit { path, files })
            }
            Did::Read(read) => (PathBuf::new(), Vec::new(), Heard::Read(read)),
            Did::Ran {
                command,
                top,
                named,
                started,
                read,
            } => {
                let seen_by_git = named.into_iter().filter(|named| !ignored.holds(named));
                let changed: Vec<PathBuf> = seen_by_git.map(|named| named.path).collect();
                let heard = Heard::Command {
                    text: command,
                    changes: if in_a_lane {
                        Vec::new()
                    } else {
                        changed.clone()
                    },
                    ignored: Vec::new(),
                    started,
                    read,
                    files: files.clone(),
                };
                (top, changed, heard)
            }
        }
    }
}

fn done_at(
    event: &Event,
    past: &PastCall,
    in_a_lane: bool,
    checkouts: &CheckoutsThen,
    root: &Path,
) -> Vec<Did> {
    let placed = |file: &Path| {
        let file = event.folder.join(file);
        let top = checkouts.around(file.parent()?)?;
        Some((
            top.to_path_buf(),
            file.strip_prefix(top).ok()?.to_path_buf(),
        ))
    };
    let in_a_tree_then = |place: PathBuf| {
        let place = os::where_it_is_or_would_be(&place);
        let top = checkouts.around(&place)?.to_path_buf();
        let below = place.strip_prefix(&top).ok()?.to_path_buf();
        Some(Below {
            seen_at: if place.exists() {
                place
            } else {
                root.join(&below)
            },
            top,
            place: below,
        })
    };
    if past.was_refused {
        return Vec::new();
    }
    let was_made = match past.end {
        End::Succeeded => true,
        End::Failed => false,
        End::NotRecorded => in_a_lane,
    };
    match known(event) {
        Some(Known::Edited(files)) => files
            .into_iter()
            .filter(|_| was_made)
            .filter_map(placed)
            .map(|(top, path)| Did::Edited { top, path })
            .collect(),
        Some(Known::Command(command)) => {
            let written = files_written(command, &event.folder);
            let mut here = written
                .named
                .iter()
                .filter_map(|file| {
                    let (top, path) = placed(file)?;
                    let named = Named {
                        path,
                        is_only_removed: written.only_removed.contains(file),
                    };
                    Some((top, named))
                })
                .peekable();
            let top = here.peek().map(|(top, _)| top.clone()).unwrap_or_default();
            let ran = by_a_past_command(command, &event.folder);
            vec![Did::Ran {
                command: command.to_owned(),
                named: here
                    .filter(|(its, _)| *its == top)
                    .map(|(_, named)| named)
                    .collect(),
                top,
                started: ran
                    .iter()
                    .map(|ran| Started::by(ran, &in_a_tree_then))
                    .collect(),
                read: ran
                    .iter()
                    .flat_map(|ran| Read::by(ran, &in_a_tree_then))
                    .collect(),
            }]
        }
        None => file_read(event)
            .filter(|_| was_made)
            .and_then(|file| Read::of_a_file(event.folder.join(file), &in_a_tree_then))
            .map(Did::Read)
            .into_iter()
            .collect(),
    }
}

fn file_read(event: &Event) -> Option<&Path> {
    match &event.moment {
        wf::hook::Moment::BeforeTool(call) => event.app.read_file(call),
        _ => None,
    }
}

impl<'g> Tally<'g> {
    fn of(guide: &'g Guide) -> Tally<'g> {
        Tally {
            guide,
            came: Vec::new(),
            others: 0,
            not_read: 0,
        }
    }

    fn count(&mut self, session: &PastSession, moments: &[Moment]) {
        if !cues::can_be_judged(self.guide) || !may_come_to(session, self.guide) {
            return;
        }
        let first =
            moments
                .iter()
                .find_map(|moment| match cues::judge(self.guide, &moment.heard) {
                    Judged::Calls { by, .. } => Some((moment, by)),
                    Judged::DoesNot(_) | Judged::HasNoSuchCue => None,
                });
        match first {
            Some((moment, by)) => self.came.push(Came {
                session: session.id.clone(),
                step: session
                    .calls
                    .iter()
                    .flat_map(|call| &call.asked_as)
                    .find_map(|event| event.step),
                when: moment.when,
                call: moment.call,
                by_a_subagent: moment.by_a_subagent,
                at: moment.at,
                matched: shown(&by).unwrap_or_default(),
            }),
            None if self.may_have_come_unread(session) => self.not_read += 1,
            None => self.others += 1,
        }
    }

    fn may_have_come_unread(&self, session: &PastSession) -> bool {
        session.not_read.is_some()
            || session.broken_lines > 0
            || session.cut_short.iter().any(|cut| match cut {
                CutShort::Command => cues::a_command_of_a_lane_may_call(self.guide),
                CutShort::Edit => cues::an_edit_may_call(self.guide),
                CutShort::RefusedAnyway => false,
            })
    }

    fn sessions(&self) -> usize {
        self.came.len() + self.others
    }

    fn mark(&self) -> Option<Mark> {
        match (self.came.len(), self.sessions()) {
            (_, 0) => None,
            (0, _) => Some(Mark::ToNone),
            (came, sessions) => (came * 2 > sessions).then_some(Mark::ToMoreThanHalf),
        }
    }

    fn at_call(&self) -> Option<(usize, usize, usize)> {
        let mut calls: Vec<usize> = self.came.iter().map(|came| came.call).collect();
        calls.sort_unstable();
        let middle = calls.get(calls.len().saturating_sub(1) / 2)?;
        Some((*calls.first()?, *middle, *calls.last()?))
    }

    fn examples(&self) -> Vec<&Came> {
        let mut newest_first: Vec<&Came> = self.came.iter().collect();
        newest_first.sort_by_key(|came| Reverse(came.at));
        let mut seen = HashSet::new();
        let (mut first, again): (Vec<&Came>, Vec<&Came>) = newest_first
            .into_iter()
            .partition(|came| seen.insert(came.matched.as_str()));
        first.extend(again);
        first.truncate(MOST_EXAMPLES);
        first
    }

    fn not_tried(&self) -> Option<&'static str> {
        self.guide.failed.as_ref().map(|_| FAILURES_ARE_NOT_KEPT)
    }

    fn in_words(&self, secrets: &Secrets) -> String {
        let mut lines = vec![format!("{} ({})", self.guide.cue, named(self.guide))];
        if cues::can_be_judged(self.guide) {
            let at = self.at_call().map(|(earliest, median, latest)| {
                format!(", half of them by call {median} (earliest {earliest}, latest {latest})")
            });
            lines.push(format!(
                "  would have come to {} of {} sessions{}",
                self.came.len(),
                self.sessions(),
                at.unwrap_or_default()
            ));
            if self.not_read > 0 {
                lines.push(format!(
                    "  {} more could not be read whole, and it is not known whether it would have come",
                    self.not_read
                ));
            }
        }
        lines.extend(self.mark().map(|mark| format!("  {}", mark.in_words())));
        lines.extend(self.not_tried().map(|why| format!("  {why}")));
        lines.extend(
            self.examples()
                .into_iter()
                .map(|came| format!("  {}", came.in_words(secrets))),
        );
        lines.join("\n")
    }

    fn json(&self, secrets: &Secrets) -> Value {
        let at_call = self.at_call().map(|(earliest, median, latest)| {
            json!({ "earliest": earliest, "median": median, "latest": latest })
        });
        let examples: Vec<Value> = self
            .examples()
            .into_iter()
            .map(|came| came.json(secrets))
            .collect();
        with(
            self.guide,
            json!({
                "came_to": self.came.len(),
                "sessions": self.sessions(),
                "sessions_not_read_whole": self.not_read,
                "at_call": at_call,
                "mark": self.mark(),
                "not_tried": self.not_tried(),
                "examples": examples,
            }),
        )
    }
}

impl Mark {
    fn in_words(self) -> &'static str {
        match self {
            Mark::ToMoreThanHalf => {
                "TOO WIDE? It would have come to more than half of the sessions: narrow what calls for it"
            }
            Mark::ToNone => {
                "TOO NARROW? It would have come to no session: widen what calls for it, or drop it"
            }
        }
    }
}

impl Came {
    fn in_words(&self, secrets: &Secrets) -> String {
        let whose = match self.step {
            None => format!("session {}", self.session),
            Some(step) => format!("unit {}, attempt {}", step.unit, step.attempt),
        };
        let call = self.call;
        let when = match self.when {
            When::Call if self.by_a_subagent => format!("at call {call} of a subagent"),
            When::Call => format!("at call {call}"),
            When::Request => format!("with the request before call {call}"),
            When::Finish => format!("at its end, after call {call}"),
        };
        format!(
            "{whose}, {when}: {}",
            one_line(&secrets.hide(&self.matched))
        )
    }

    fn json(&self, secrets: &Secrets) -> Value {
        json!({
            "session": self.session,
            "unit": self.step.map(|step| step.unit.0),
            "attempt": self.step.map(|step| step.attempt),
            "at": self.at,
            "when": self.when,
            "call": self.call,
            "by_a_subagent": self.by_a_subagent,
            "matched": secrets.hide(&self.matched),
        })
    }
}

impl Sessions {
    fn in_words(&self) -> String {
        let mut lines = vec![format!(
            "Looked at {} past sessions someone opened and {} of lanes",
            self.opened, self.of_lanes
        )];
        let left_out = [
            (
                self.cut_short,
                "calls are not looked at: the log kept only their start",
            ),
            (
                self.forgotten,
                "sessions are left out: they were forgotten on request",
            ),
        ];
        lines.extend(
            left_out
                .into_iter()
                .filter(|(count, _)| *count > 0)
                .map(|(count, what)| format!("{count} {what}")),
        );
        lines.join("\n")
    }
}
