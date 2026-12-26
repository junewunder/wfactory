use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use anyhow::{Context, ensure};
use facts::ToldOf;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;
use serde_json::Value;

use crate::calls::{Calls, Session, SessionCalls, StateLog, sessions_of};
use crate::judged::{Coverage, Reason};
use crate::offered::counted;
use crate::offered_commands::run_by_hand;
use crate::offers::Offer;
use crate::repo_pieces::{Piece, PieceKind, RepoPieces, Stands, quoted};
use crate::state_lookups::asks_the_tracker_in_the_shell;

#[cfg(test)]
mod tests;

const MOST_FILES_NAMED: usize = 5;
const FILE_TO_FILL_IN: &str = "DEFINED_IN";

const OFFERED_TO_OPENED: &str = "
SELECT opened.session, offered.at, json_extract(offered.fields, '$.tools'),
  json_extract(offered.fields, '$.checks'), json_extract(offered.fields, '$.jobs')
FROM event AS offered
LEFT JOIN event AS started ON started.name = 'mcp.owner_session_started'
  AND json_extract(started.fields, '$.owner_session') = json_extract(offered.fields, '$.owner_session')
LEFT JOIN state.opened_session AS served
  ON served.id = json_extract(started.fields, '$.opened_session')
LEFT JOIN state.opened_session AS opened ON opened.id = served.id
  OR (opened.app = served.app AND opened.pid = served.pid
    AND opened.process_started = served.process_started)
WHERE offered.name = 'tools.offered'
  AND json_extract(offered.fields, '$.owner_session') IS NOT NULL
ORDER BY offered.id";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    Used,
    DoneByHand,
    NotKnownToBeOffered,
    TooNewToSay,
    TooFewSessionsToSay,
    Unused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PieceUse {
    #[serde(flatten)]
    pub piece: Piece,
    pub standing: Standing,
    pub sessions_that_had_it: usize,
    pub sessions_that_used_it: usize,
    pub last_use: Option<Timestamp>,
    pub sessions_by_hand: Option<usize>,
    pub first_had: Option<Timestamp>,
    pub sessions_of_lanes_that_used_it: Option<usize>,
    pub defined_in: Vec<PathBuf>,
    pub retire: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OfferedToOpened {
    #[serde(flatten)]
    pub coverage: Coverage,
    pub until: Timestamp,
    pub min_sessions: usize,
    pub min_days: i64,
    pub pieces: Vec<PieceUse>,
    pub shadowed_by_the_persons_own: Vec<String>,
    pub history_is_whole: bool,
    pub no_transcripts_at: Option<PathBuf>,
}

pub(crate) struct Enough {
    pub sessions: usize,
    pub days: i64,
}

impl Enough {
    pub fn fits_in(&self, since: Option<SignedDuration>) -> anyhow::Result<()> {
        let days = self.days;
        ensure!(
            since.is_none_or(|since| since >= SignedDuration::from_hours(24 * days)),
            "a period shorter than --min-days, here {days} days, is too short to call a piece unused: give a longer --since or a smaller --min-days"
        );
        Ok(())
    }
}

#[derive(Clone, Default)]
struct Served {
    named: BTreeSet<Piece>,
    before_checks_and_jobs_were_named: bool,
}

#[derive(Default)]
struct ToolsServed {
    newest: BTreeSet<Piece>,
    by_session: HashMap<String, Served>,
    each_time: Vec<(Timestamp, Served)>,
}

#[derive(Default)]
struct UsedInLanes {
    sessions: BTreeMap<Piece, BTreeSet<Session>>,
    cut_off: BTreeSet<PieceKind>,
}

struct Met<'a> {
    at: Timestamp,
    told_of: &'a ToldOf,
    used: Vec<(Piece, Timestamp)>,
    served: Option<&'a Served>,
    by_hand: BTreeSet<Piece>,
}

fn named_in(kind: PieceKind, list: &Value) -> Option<Vec<Piece>> {
    let names: Vec<String> = serde_json::from_str(list.as_str()?).ok()?;
    Some(names.iter().map(|name| Piece::new(kind, name)).collect())
}

fn tool(name: &str) -> Piece {
    Piece::new(PieceKind::Tool, name)
}

fn done_by_hand(calls: &Calls, here: &RepoPieces, session: &SessionCalls) -> BTreeSet<Piece> {
    let mut done = BTreeSet::new();
    let ran = session
        .calls
        .iter()
        .filter(|call| !call.result.as_ref().is_some_and(|result| result.refused));
    for call in ran {
        for piece in run_by_hand(calls, &here.commands, call) {
            let piece = Piece::from(piece);
            done.insert(tool(match piece.kind {
                PieceKind::Check => lane::RUN_CHECK_TOOL,
                _ => lane::START_JOB_TOOL,
            }));
            done.insert(piece);
        }
        if asks_the_tracker_in_the_shell(calls, call) {
            done.insert(tool(lane::GITHUB_READ_TOOL));
        }
    }
    done
}

fn is_seen_by_hand(piece: &Piece) -> bool {
    match piece.kind {
        PieceKind::Check | PieceKind::Job => true,
        PieceKind::Tool => [
            lane::RUN_CHECK_TOOL,
            lane::START_JOB_TOOL,
            lane::GITHUB_READ_TOOL,
        ]
        .contains(&piece.name.as_str()),
        PieceKind::Skill | PieceKind::Agent => false,
    }
}

impl StateLog {
    fn tools_served(&self) -> anyhow::Result<ToolsServed> {
        let mut found = ToolsServed::default();
        for row in self.reader.query(OFFERED_TO_OPENED)?.rows {
            let [session, at, tools, checks, jobs] = row.as_slice() else {
                anyhow::bail!("an offer has {} columns, not 5", row.len());
            };
            let Some(tools) = named_in(PieceKind::Tool, tools) else {
                continue;
            };
            found.newest = tools.iter().cloned().collect();
            let checks = named_in(PieceKind::Check, checks);
            let jobs = named_in(PieceKind::Job, jobs);
            let offer = Served {
                before_checks_and_jobs_were_named: checks.is_none() || jobs.is_none(),
                named: tools
                    .into_iter()
                    .chain(checks.into_iter().chain(jobs).flatten())
                    .collect(),
            };
            if let Some(session) = session.as_str() {
                let served = found.by_session.entry(session.to_owned()).or_default();
                served.named.extend(offer.named.iter().cloned());
                served.before_checks_and_jobs_were_named |= offer.before_checks_and_jobs_were_named;
            }
            let at = at.as_i64().context("the time of an offer is no integer")?;
            found
                .each_time
                .push((Timestamp::from_microsecond(at)?, offer));
        }
        Ok(found)
    }

    fn first_offered_in_lanes(&self) -> anyhow::Result<BTreeMap<Piece, Timestamp>> {
        let mut first = BTreeMap::new();
        for step in self.steps()?.by_effect.values() {
            let Offer::Known(offered) = step.offer() else {
                continue;
            };
            let at = Timestamp::from_millisecond(step.started_at_millis)?;
            for (kind, commands) in [
                (PieceKind::Check, &offered.checks),
                (PieceKind::Job, &offered.jobs),
            ] {
                for command in commands {
                    let known = first.entry(Piece::new(kind, &command.name)).or_insert(at);
                    *known = at.min(*known);
                }
            }
        }
        Ok(first)
    }

    fn used_in_lanes(
        &self,
        here: &RepoPieces,
        since_micros: Option<i64>,
    ) -> anyhow::Result<UsedInLanes> {
        let mut used = UsedInLanes::default();
        for session in sessions_of(&self.sources()?, since_micros) {
            for call in &session.calls {
                let (tool, input) = (&call.logged.tool, &call.logged.input);
                let input = serde_json::from_str(input).unwrap_or_else(|_| {
                    used.cut_off.extend(Piece::kind_named_by(tool));
                    Value::Null
                });
                for piece in Piece::used_by(tool, &input) {
                    used.sessions
                        .entry(here.the_one_asked_for(&piece))
                        .or_default()
                        .insert(session.session);
                }
            }
        }
        Ok(used)
    }

    pub(crate) fn offered_to_opened(
        &self,
        calls: &Calls,
        here: &RepoPieces,
        (since_micros, until): (Option<i64>, Timestamp),
        enough: &Enough,
        retires_with: Option<&str>,
    ) -> anyhow::Result<OfferedToOpened> {
        let served = self.tools_served()?;
        let since = since_micros.map(Timestamp::from_microsecond).transpose()?;
        let mut not_whole = Vec::new();
        let mut met = Vec::new();
        let mut only_had = Vec::new();
        for session in &calls.sessions {
            let Some(opened) = calls.opened.get(&session.session) else {
                continue;
            };
            let used = opened.pieces.used.iter();
            let mut one = Met {
                at: Timestamp::from_microsecond(session.last_at_micros)?,
                told_of: &opened.pieces.told_of,
                used: used
                    .map(|(piece, at)| (here.the_one_asked_for(piece), *at))
                    .collect(),
                served: served.by_session.get(&opened.id),
                by_hand: BTreeSet::new(),
            };
            if since.is_some_and(|since| one.at < since) {
                only_had.push(one);
            } else if session.is_from_the_log() || session.calls_missing() {
                not_whole.push(Reason::CallsMissing);
                only_had.push(one);
            } else {
                one.by_hand = done_by_hand(calls, here, session);
                met.push(one);
            }
        }
        let first_had = |stands: &Stands| {
            let by_sessions = met.iter().chain(&only_had);
            let by_sessions = by_sessions.filter(|one| one.had_or_used(stands));
            let by_offers = served.each_time.iter();
            let by_offers = by_offers.filter(|(at, offer)| offer.names(stands, *at));
            by_sessions
                .map(|one| one.at)
                .chain(by_offers.map(|(at, _)| *at))
                .min()
        };
        let first_in_lanes = self.first_offered_in_lanes()?;
        let lanes = self.used_in_lanes(here, since_micros)?;
        let checks = here.commands.checks.iter();
        let checks = checks.map(|check| Piece::new(PieceKind::Check, &check.name));
        let jobs = here.commands.jobs.iter();
        let jobs = jobs.map(|job| Piece::new(PieceKind::Job, &job.name));
        let pieces = checks
            .chain(jobs)
            .chain(served.newest.iter().cloned())
            .map(|piece| Stands {
                since: first_in_lanes.get(&piece).copied(),
                piece,
                path: None,
            })
            .chain(here.kept_in_files.iter().cloned())
            .map(|stands| {
                let found =
                    PieceUse::of(&stands, first_had(&stands), &met, &lanes, (until, enough));
                match found.standing {
                    Standing::Unused => found.with_how_to_retire(&stands, here, &met, retires_with),
                    _ => found,
                }
            })
            .collect();
        Ok(OfferedToOpened {
            coverage: Coverage::new(
                met.len() + not_whole.len(),
                not_whole.len(),
                not_whole.iter(),
            ),
            until,
            min_sessions: enough.sessions,
            min_days: enough.days,
            pieces,
            shadowed_by_the_persons_own: here.shadowed_by_the_persons_own.clone(),
            history_is_whole: here.history_is_whole,
            no_transcripts_at: None,
        })
    }
}

impl Met<'_> {
    fn last_use(&self, stands: &Stands) -> Option<Timestamp> {
        let stood = |at: &Timestamp| !stands.is_kept_in_a_file() || stands.stood_at(*at);
        self.used
            .iter()
            .filter(|(piece, _)| *piece == stands.piece)
            .map(|(_, at)| *at)
            .filter(stood)
            .max()
    }

    fn had(&self, stands: &Stands) -> bool {
        let piece = &stands.piece;
        let told_of = match piece.kind {
            PieceKind::Skill => &self.told_of.skills,
            PieceKind::Agent => &self.told_of.agents,
            PieceKind::Check | PieceKind::Job | PieceKind::Tool => {
                return self
                    .served
                    .is_some_and(|served| served.names(stands, self.at));
            }
        };
        told_of.contains(&piece.name) && stands.stood_at(self.at)
    }

    fn had_or_used(&self, stands: &Stands) -> bool {
        self.had(stands) || self.last_use(stands).is_some()
    }
}

impl Served {
    fn names(&self, stands: &Stands, at: Timestamp) -> bool {
        let runs_it = match stands.piece.kind {
            PieceKind::Check => lane::RUN_CHECK_TOOL,
            PieceKind::Job => lane::START_JOB_TOOL,
            PieceKind::Tool | PieceKind::Skill | PieceKind::Agent => {
                return self.named.contains(&stands.piece);
            }
        };
        self.named.contains(&stands.piece)
            || (self.before_checks_and_jobs_were_named
                && self.named.contains(&tool(runs_it))
                && stands.since.is_some_and(|since| since <= at))
    }
}

impl Stands {
    fn is_kept_in_a_file(&self) -> bool {
        self.path.is_some()
    }

    fn stood_at(&self, at: Timestamp) -> bool {
        self.since.is_none_or(|since| since <= at)
    }
}

impl PieceUse {
    fn of(
        stands: &Stands,
        first_had: Option<Timestamp>,
        met: &[Met<'_>],
        lanes: &UsedInLanes,
        (until, enough): (Timestamp, &Enough),
    ) -> PieceUse {
        let piece = stands.piece.clone();
        let uses: Vec<Timestamp> = met.iter().filter_map(|one| one.last_use(stands)).collect();
        let had = met.iter().filter(|one| one.had_or_used(stands)).count();
        let sessions_by_hand = is_seen_by_hand(&piece).then(|| {
            met.iter()
                .filter(|one| first_had.is_none_or(|first| one.at >= first))
                .filter(|one| one.by_hand.contains(&piece))
                .count()
        });
        let is_new = |first: Timestamp| {
            until.duration_since(first) < SignedDuration::from_hours(24 * enough.days)
        };
        let standing = match first_had.filter(|_| had > 0) {
            _ if !uses.is_empty() => Standing::Used,
            _ if sessions_by_hand.is_some_and(|sessions| sessions > 0) => Standing::DoneByHand,
            None => Standing::NotKnownToBeOffered,
            Some(first) if is_new(first) => Standing::TooNewToSay,
            Some(_) if had < enough.sessions => Standing::TooFewSessionsToSay,
            Some(_) => Standing::Unused,
        };
        let is_unread = lanes.cut_off.contains(&piece.kind);
        let used_in_lanes = lanes.sessions.get(&piece).map(BTreeSet::len);
        PieceUse {
            sessions_that_had_it: had,
            sessions_that_used_it: uses.len(),
            last_use: uses.into_iter().max(),
            sessions_by_hand,
            first_had,
            sessions_of_lanes_that_used_it: used_in_lanes.or((!is_unread).then_some(0)),
            defined_in: Vec::new(),
            retire: None,
            standing,
            piece,
        }
    }

    fn with_how_to_retire(
        self,
        stands: &Stands,
        here: &RepoPieces,
        met: &[Met<'_>],
        retires_with: Option<&str>,
    ) -> PieceUse {
        let defined_in = match &stands.path {
            Some(path) => vec![path.clone()],
            None => here.files_that_name(&self.piece.name),
        };
        let is_used_in_lanes = self
            .sessions_of_lanes_that_used_it
            .is_some_and(|sessions| sessions > 0);
        let had_at = || {
            let had = met.iter().filter(|one| one.had(stands));
            had.map(|one| one.at)
        };
        let retire = retires_with
            .zip(had_at().min().zip(had_at().max()))
            .filter(|_| !is_used_in_lanes && !defined_in.is_empty())
            .map(|(command, period)| self.retirement(command, stands, &defined_in, period));
        PieceUse {
            defined_in,
            retire,
            ..self
        }
    }

    fn retirement(
        &self,
        command: &str,
        stands: &Stands,
        defined_in: &[PathBuf],
        (first, last): (Timestamp, Timestamp),
    ) -> String {
        let named = self.named();
        let path = match defined_in {
            [one] => lane::shell_join(&[one.display().to_string()]),
            _ => format!("\"${FILE_TO_FILL_IN}\""),
        };
        let text = if stands.is_kept_in_a_file() {
            String::new()
        } else {
            format!(" --text {}", lane::shell_join(&[quoted(&self.piece.name)]))
        };
        let by_hand = match self.sessions_by_hand {
            Some(_) => "none did the same by hand",
            None => "whether one did the same by hand is not known",
        };
        let observed = format!(
            "None of {} that had {named}, from {} to {}, used it, and {by_hand}",
            counted(self.sessions_that_had_it, "session"),
            day_of(first),
            day_of(last)
        );
        let said = |text: String| lane::shell_join(&[text]);
        format!(
            "{command} --title {} --path {path}{text} --observed {} --return-when {}",
            said(format!("{named} is retired, since no session used it")),
            said(observed),
            said(format!("Sessions do by hand what {named} did")),
        )
    }

    fn named(&self) -> String {
        format!("the {} {}", self.piece.kind, self.piece.name)
    }

    fn in_words(&self) -> String {
        let had = counted(self.sessions_that_had_it, "session");
        match self.standing {
            Standing::Used => String::from("used"),
            Standing::DoneByHand => String::from("done by hand"),
            Standing::NotKnownToBeOffered => {
                String::from("no session in this period is known to have had it")
            }
            Standing::TooNewToSay => {
                let first = self.first_had.map(day_of).unwrap_or_default();
                format!("too new to say: {had} had it since {first}")
            }
            Standing::TooFewSessionsToSay => format!("too few sessions to say: {had} had it"),
            Standing::Unused => String::from("unused"),
        }
    }

    fn how_to_retire(&self) -> String {
        let by_hand = match self.sessions_by_hand {
            Some(_) => "nor done by hand",
            None => "and whether one did the same by hand is not known",
        };
        let mut words = format!(
            "  {} {}: not used in {}, {by_hand}",
            self.piece.kind,
            self.piece.name,
            counted(self.sessions_that_had_it, "session")
        );
        match self.sessions_of_lanes_that_used_it {
            Some(0) => {}
            Some(sessions) => {
                words.push_str(&format!(
                    "\n    {} of a lane or reviewer used it, so no retirement is drafted",
                    counted(sessions, "session")
                ));
                return words;
            }
            None => words.push_str(
                "\n    whether a lane's session used it is not known: the log cut the input of a call that may name it",
            ),
        }
        let files: Vec<String> = self
            .defined_in
            .iter()
            .take(MOST_FILES_NAMED)
            .map(|file| file.display().to_string())
            .collect();
        let left = self.defined_in.len().saturating_sub(MOST_FILES_NAMED);
        let more = match left {
            0 => String::new(),
            left => format!(" and {left} more, which --json lists"),
        };
        match (files.as_slice(), &self.retire) {
            ([], _) => words.push_str("\n    no file of this repository defines it"),
            ([one], None) => words.push_str(&format!("\n    it is defined in {one}")),
            ([_], Some(retire)) => words.push_str(&format!("\n    {retire}")),
            (several, retire) => {
                words.push_str(&format!("\n    named in {}{more}", several.join(", ")));
                if let Some(retire) = retire {
                    words.push_str(&format!(
                        "\n    set {FILE_TO_FILL_IN} to the one that defined it\n    {retire}"
                    ));
                }
            }
        }
        words
    }
}

fn day_of(at: Timestamp) -> String {
    at.strftime("%Y-%m-%d").to_string()
}

impl OfferedToOpened {
    pub fn human(&self) -> String {
        if let Some(folder) = &self.no_transcripts_at {
            return format!(
                "sessions someone opened are not known: Claude Code keeps their transcripts in {}, which does not exist",
                folder.display()
            );
        }
        if self.coverage.sessions_examined == 0 {
            return String::from("no session someone opened has a transcript in this period");
        }
        let mut lines = vec![self.coverage.human()];
        if !self.pieces.is_empty() {
            let mut rows = vec![
                [
                    "KIND", "NAME", "HAD IT", "USED IT", "LAST USE", "BY HAND", "",
                ]
                .map(String::from),
            ];
            rows.extend(self.pieces.iter().map(|found| {
                [
                    found.piece.kind.to_string(),
                    found.piece.name.clone(),
                    found.sessions_that_had_it.to_string(),
                    found.sessions_that_used_it.to_string(),
                    found
                        .last_use
                        .map_or_else(|| String::from("-"), |at| format!("{at:.0}")),
                    found
                        .sessions_by_hand
                        .map_or_else(|| String::from("unknown"), |count| count.to_string()),
                    found.in_words(),
                ]
            }));
            lines.push(wf::table(&rows));
        }
        let unused: Vec<String> = self
            .pieces
            .iter()
            .filter(|found| found.standing == Standing::Unused)
            .map(PieceUse::how_to_retire)
            .collect();
        lines.push(format!(
            "\nUnused (had by at least {}, and first had at least {} ago)",
            counted(self.min_sessions, "session"),
            counted(usize::try_from(self.min_days).unwrap_or_default(), "day")
        ));
        if unused.is_empty() {
            lines.push(String::from("  none"));
        }
        if self.pieces.iter().any(|found| found.retire.is_some()) {
            lines.push(String::from(
                "  Each command records a retirement: take the piece out first. Nothing was run.",
            ));
        }
        lines.extend(unused);
        if !self.shadowed_by_the_persons_own.is_empty() {
            lines.push(format!(
                "\nLeft out, since a skill of the same name in your own folder is used in its place: {}",
                self.shadowed_by_the_persons_own.join(", ")
            ));
        }
        if !self.history_is_whole {
            lines.push(String::from(
                "\nThis clone does not have all of its history, so a skill or agent may be older than it looks here. Get the rest with git fetch --unshallow",
            ));
        }
        lines.join("\n")
    }
}
