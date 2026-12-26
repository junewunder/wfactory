mod chance;
mod effect;
mod measure;
mod weigh;
mod words;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;
use clap::{Arg, ArgAction, ArgMatches, Command};
use facts::harness::{Around, Change, Side, Sought, Turned, Which};
use facts::{Facts, Keeping, Kind, Sessions, StartedBy, View, folders, since_arg, transcripts_arg};
use jiff::Timestamp;
use recaps::LeftWork;
use serde::Serialize;
use wf::Hand;

pub use self::effect::{Effect, Effected, effect};
use self::measure::{IfNoneHasIt, Known, Measure};
use self::weigh::{Measured, Ran, Weighed, weigh};
use crate::assignment::AssignmentFiles;

const PIECE: &str = "piece";
const MEASURE: &str = "measure";
const LOOKED_AT_BEFORE: &str = "
SELECT DISTINCT json_extract(fields, '$.piece'), json_extract(fields, '$.commit'),
  json_extract(fields, '$.measure')
FROM event WHERE name = 'harness_change.looked_at'";

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Looked {
    measure: String,
    #[serde(flatten)]
    weighed: Weighed,
}

struct Compared {
    ran: Vec<Ran>,
    looked: Vec<Looked>,
    values: Vec<BTreeMap<String, Measured>>,
    measures_looked_at: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Report {
    piece: String,
    kind: Kind,
    change: Change,
    at: Timestamp,
    commit: String,
    branch: String,
    since: Timestamp,
    history_is_cut_short: bool,
    sessions: usize,
    sessions_before: usize,
    sessions_after: usize,
    on_neither_side: BTreeMap<String, usize>,
    sessions_derived_another_way: usize,
    measures_looked_at: usize,
    looked: Vec<Looked>,
}

pub const fn before_after<K: Keeping>() -> View {
    View {
        declare,
        run: run::<K>,
    }
}

fn declare() -> Command {
    Command::new("before-after")
        .about("Say whether sessions did better with a piece of the harness than before it, or why that cannot be told")
        .arg(
            Arg::new(PIECE)
                .value_name("PIECE")
                .required(true)
                .help("The piece as facts harness names it, such as guides/greet.md"),
        )
        .arg(
            Arg::new(MEASURE)
                .long(MEASURE)
                .value_name("NAME")
                .required(true)
                .action(ArgAction::Append)
                .value_parser(str::parse::<Measure>)
                .help("What to compare: unchecked-last-edits, calls-before-first-edit, tokens, or a friction as friction list names it, such as detour:sleep-poll. Less of each is better. Give it again for another measure"),
        )
        .arg(since_arg("30d", "Only changes this recent, and sessions with an event this recent, such as 12h or 90d"))
        .arg(transcripts_arg())
        .after_help("A session counts by the commit it started at, as in facts harness, and not by its date. For a piece added in the period, the sessions that had it in any state are compared with those that did not have it. For one that stood before the period, the last change to it is taken, and the state from then on is compared with the one just before: a shorter --since gives the last change of a piece also added a while ago.\n\nThe verdict is \"cannot tell\" with fewer than 8 comparable sessions on each side, or when something else differs clearly between the sides: the model, the app or its version, who started the sessions, the place of the work (the two top folders with the most edits) or its size (the edits). When sessions of each model ran on both sides, they are compared within each model, and so for the app, its version, the starter and the place when these differ. A session with none like it on the other side is then left out and counted.\n\nOtherwise it is \"better\" or \"worse\" when so large a difference would come up by chance at most once in 20 times, if the sides did not differ. That is found by dealing the same sessions out to the two sides again and again. If not, it is \"no clear difference\", with the number of sessions, split as these are, that would show one of this size.\n\nThe more measures are looked at, the likelier one of them differs by chance, so the number looked at for this change is given, those of earlier runs in this checkout included.\n\nTokens are all a session and its subagents used, cached or not. Of Codex, those of subagents are not known. Calls before the first edit are those of the session itself. A session that still works, or was cut off in the middle of a turn, has no tokens or last edit to compare. Each session that is not counted is given with the reason.\n\nThis tells what went together with the change. Something it does not look at may still have caused it.")
}

fn joined(names: &[String]) -> Option<String> {
    let names: BTreeSet<&str> = names.iter().map(String::as_str).collect();
    (!names.is_empty()).then(|| names.into_iter().collect::<Vec<_>>().join(" and "))
}

fn version_of(facts: &Facts) -> Option<String> {
    let versions: Option<Vec<String>> = facts
        .formats
        .as_ref()?
        .iter()
        .map(|format| format.version.clone())
        .collect();
    Some(format!("{} {}", facts.app, joined(&versions?)?))
}

fn ran(facts: &Facts, side: Side, left: &BTreeMap<String, LeftWork>) -> Ran {
    let started_by = facts.started_by.map(|by| match by {
        StartedBy::Lane { .. } => String::from("a lane"),
        by => by.to_string(),
    });
    Ran {
        session: facts.session.clone(),
        side,
        model: facts.models.as_deref().and_then(joined),
        app: Some(facts.app.clone()),
        app_version: version_of(facts),
        started_by,
        place: left.get(&facts.session).and_then(|left| left.place.clone()),
        edits: facts.edits,
    }
}

fn looked_at_before(
    state_dir: &Path,
    piece: &str,
    commit: &str,
) -> anyhow::Result<BTreeSet<String>> {
    let log = wf::log_path(state_dir);
    if !log.exists() {
        return Ok(BTreeSet::new());
    }
    let reader = logdb::Reader::open(&log, None)
        .with_context(|| format!("cannot read the log at {}", log.display()))?;
    Ok(reader
        .query(LOOKED_AT_BEFORE)?
        .rows
        .into_iter()
        .filter_map(|row| match row.as_slice() {
            [of, at, measure] if of == piece && at == commit => measure.as_str().map(str::to_owned),
            _ => None,
        })
        .collect())
}

fn asked_measures(asked: &ArgMatches) -> Vec<Measure> {
    let mut measures: Vec<Measure> = Vec::new();
    for measure in asked.get_many::<Measure>(MEASURE).into_iter().flatten() {
        if !measures.iter().any(|known| known.name() == measure.name()) {
            measures.push(measure.clone());
        }
    }
    measures
}

fn on_neither_side(around: &Around) -> BTreeMap<String, usize> {
    let mut counted = BTreeMap::new();
    for (_, side) in &around.sessions {
        if let Err(why) = side {
            *counted.entry(why.to_string()).or_default() += 1;
        }
    }
    counted
}

fn compare(
    hand: &Hand<'_, impl Sized>,
    sessions: &Sessions,
    around: &Around,
    measures: &[Measure],
    (files, if_none_has_it): (AssignmentFiles, IfNoneHasIt),
) -> anyhow::Result<Compared> {
    let sided: Vec<(&Facts, Side)> = around
        .sessions
        .iter()
        .filter_map(|(facts, side)| Some((facts, side.ok()?)))
        .collect();
    let every: Vec<Facts> = sided.iter().map(|(facts, _)| (*facts).clone()).collect();
    let left = recaps::left_by(sessions, every.clone())?;
    let ran: Vec<Ran> = sided
        .iter()
        .map(|(facts, side)| ran(facts, *side, &left))
        .collect();
    let known = Known::of(hand, sessions, (&every, &left), measures, files)?;
    let values = measures
        .iter()
        .map(|measure| known.by_session(measure, if_none_has_it))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let looked = measures
        .iter()
        .zip(&values)
        .map(|(measure, values)| Looked {
            measure: measure.name().to_owned(),
            weighed: weigh(&ran, values, measure.counts()),
        })
        .collect();
    let mut in_all = looked_at_before(hand.state_dir(), &around.piece, &around.commit)?;
    for measure in measures {
        if in_all.insert(measure.name().to_owned()) {
            tracing::info!(
                name: "harness_change.looked_at",
                piece = around.piece.as_str(),
                commit = around.commit.as_str(),
                measure = measure.name(),
                "harness_change.looked_at"
            );
        }
    }
    Ok(Compared {
        ran,
        looked,
        values,
        measures_looked_at: in_all.len(),
    })
}

fn run<K: Keeping>(asked: &ArgMatches, hand: &Hand<'_, ()>) -> anyhow::Result<ExitCode> {
    let piece = asked
        .get_one::<String>(PIECE)
        .context("facts before-after needs a PIECE")?;
    let since = facts::since(asked, hand)?;
    let sessions = Sessions::find(hand, &folders(asked))?.with_harness::<K>(hand)?;
    let around = sessions.around(
        hand,
        Sought {
            piece: Which::At(piece),
            since,
            turned: Turned::AtItsLastChange,
        },
    )?;
    let how = (AssignmentFiles::default(), IfNoneHasIt::SayWhereNamesAre);
    let compared = compare(hand, &sessions, &around, &asked_measures(asked), how)?;
    let on = |wanted| compared.ran.iter().filter(|one| one.side == wanted).count();
    let report = Report {
        on_neither_side: on_neither_side(&around),
        sessions: around.sessions.len(),
        sessions_before: on(Side::Before),
        sessions_after: on(Side::After),
        piece: around.piece,
        kind: around.kind,
        change: around.change,
        at: around.at,
        commit: around.commit,
        branch: around.branch,
        since: around.since,
        history_is_cut_short: around.history_is_cut_short,
        sessions_derived_another_way: around.sessions_derived_another_way,
        measures_looked_at: compared.measures_looked_at,
        looked: compared.looked,
    };
    hand.show(&report.in_words(), &serde_json::to_value(&report)?)?;
    Ok(ExitCode::SUCCESS)
}
