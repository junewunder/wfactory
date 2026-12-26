use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use lane::{CheckAnswer, CheckInTree};
use logdb::{EventRow, Filter, Reader};
use serde::Deserialize;
use serde_json::Value;
use wf::first_look::WorkTree;
use wf::guard::CheckoutsThen;
use wf::hook::App;
use wf::report::{BASH_TOOL, SessionKey, session_of};

use crate::check::{NamedChecks, Outcome, Tally};
use crate::facts::{DerivedAs, Ended, Facts, Source, StartedBy};
use crate::harness::Start;
use crate::kept::store_has;
use crate::past::Of;
use crate::reading::{CLAUDE_CODE, edits};

const STARTED: &str = "worker.selected";
const REVIEW_ENDED: &str = "review.ended";
const ENDED: [&str; 2] = ["session.ended", REVIEW_ENDED];
const CHECK_TRIED: &str = "check.tried";
const GUIDE_GIVEN: &str = "guide.delivered";
const GUARD_FIRED: &str = "guard.fired";
const REFUSED_BEFORE_THERE_WERE_GUARDS: &str = "shell.refused";
const GUARD_THAT_REFUSES_IT_NOW: &str = "offered";
const REFUSED: &str = "refusal";
const TOLD_THE_AGENT: &str = "for_agent";
pub const GUIDES: &str = "guides";
pub const GUIDES_AFTER_SHELL: &str = "guides-after-shell";
pub const GUIDES_NOTES_IN_A_LANE: &str = "guides-notes-in-a-lane";
const COUNTED_BY_WHAT_THEY_GAVE: &[&str] = &[wf::start::START_TEXT, GUIDES, GUIDES_AFTER_SHELL];
const CLAUDE: &str = "claude";

const HOOKS_HEARD: &str = "
SELECT DISTINCT json_extract(fields, '$.session') FROM span
WHERE name = 'hook' AND json_extract(fields, '$.session') IS NOT NULL";

const HOOK_ANSWERS: &str = "
SELECT json_extract(span.fields, '$.session'), json_extract(event.fields, '$.handler'),
  json_extract(event.fields, '$.answered')
FROM event JOIN span ON span.id = event.span
WHERE event.name = 'hook.answered' AND json_extract(span.fields, '$.session') IS NOT NULL";

const CHECKS_OFFERED: &str = "
SELECT DISTINCT json_extract(input, '$.may_run') FROM state.effect
WHERE kind IN ('session', 'review') AND json_valid(input)
  AND json_type(input, '$.may_run') = 'array'";

const FIRST_LOOK: &str = "first_look";

const FIRST_LOOKS: &str = "
SELECT first_look.id, opened_session.session, first_look.work_tree, first_look.head,
  first_look.may_miss_some
FROM state.first_look JOIN state.opened_session
  ON opened_session.id = first_look.opened_session
WHERE opened_session.app IN ";

const FOUND_UNCOMMITTED: &str = "
SELECT first_look, CAST(path AS TEXT) FROM state.found_changed ORDER BY first_look, path";

const BUILDS_OF_LANES: &str = "
SELECT json_extract(fields, '$.unit'), json_extract(fields, '$.attempt'),
  json_extract(fields, '$.effect'), json_extract(fields, '$.build')
FROM event WHERE name = 'tools.offered' AND json_extract(fields, '$.unit') IS NOT NULL
  AND json_extract(fields, '$.build') IS NOT NULL ORDER BY id";

const BUILDS_OF_OPENED: &str = "
SELECT opened_session.session, json_extract(offered.fields, '$.build')
FROM event AS offered
JOIN event AS started ON started.name = 'mcp.owner_session_started'
  AND json_extract(started.fields, '$.owner_session') = json_extract(offered.fields, '$.owner_session')
JOIN state.opened_session
  ON opened_session.id = json_extract(started.fields, '$.opened_session')
WHERE offered.name = 'tools.offered' AND json_extract(offered.fields, '$.build') IS NOT NULL
ORDER BY offered.id";

#[derive(Deserialize)]
struct Offered {
    command: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct Run {
    session: Option<String>,
    unit: i64,
    attempt: i64,
    effect: Option<i64>,
    started_as: Option<i64>,
    start: Option<Start>,
    app: Option<String>,
    model: Option<String>,
    workspace: Option<PathBuf>,
    calls: Option<u64>,
    started_at: Option<Timestamp>,
    ended_at: Option<Timestamp>,
    answered: bool,
    is_a_review: bool,
    job_still_runs: bool,
}

type Counted = BTreeMap<String, u64>;

#[derive(Debug, Clone, Default)]
struct Heard {
    guards: Option<Counted>,
    guides: Option<Counted>,
}

struct CallMade {
    tool: String,
    input: String,
}

#[derive(Default)]
pub(crate) struct Log {
    reader: Option<Reader>,
    lanes: BTreeMap<String, BTreeMap<i64, Run>>,
    heard: HashMap<String, Heard>,
    may_have_been_refused: HashSet<String>,
    first_looks: HashMap<String, Vec<(PathBuf, Start)>>,
    builds: HashMap<String, String>,
    pub(crate) checks_offered: Vec<Vec<String>>,
    pub(crate) lane_sessions_without_an_id: usize,
    last_of_those_without_an_id: Vec<Option<Timestamp>>,
}

impl Run {
    fn last_known(&self) -> Option<Timestamp> {
        match self.job_still_runs {
            true => None,
            false => self.ended_at.or(self.started_at),
        }
    }

    fn may_have_run_since(last_known: Option<Timestamp>, since: Timestamp) -> bool {
        last_known.is_none_or(|last| last >= since)
    }
}

fn count(counted: &mut Option<Counted>, name: &str) {
    *counted
        .get_or_insert_default()
        .entry(name.to_owned())
        .or_default() += 1;
}

fn text(fields: &Value, name: &str) -> Option<String> {
    fields[name].as_str().map(str::to_owned)
}

fn at(row: &EventRow) -> anyhow::Result<Timestamp> {
    from_micros(row.at_micros)
}

pub(crate) fn from_micros(micros: i64) -> anyhow::Result<Timestamp> {
    Timestamp::from_microsecond(micros)
        .with_context(|| format!("the log has an event at {micros} µs, a time out of range"))
}

fn named(name: &str) -> Filter {
    Filter {
        name: Some(name.to_owned()),
        limit: u32::MAX,
        ..Filter::default()
    }
}

fn app_of(provider: &str) -> &str {
    match provider {
        CLAUDE => CLAUDE_CODE,
        other => other,
    }
}

fn sum_if_all_known(counts: impl IntoIterator<Item = Option<u64>>) -> Option<u64> {
    counts.into_iter().sum()
}

impl Log {
    pub(crate) fn open(state_dir: &Path) -> anyhow::Result<Log> {
        let path = wf::log_path(state_dir);
        if !path.try_exists()? {
            return Ok(Log::default());
        }
        let store = state_dir.join(wf::DATABASE_FILE);
        let store = store.try_exists()?.then_some(store);
        let reader = Reader::open(&path, store.as_deref())
            .with_context(|| format!("cannot read the log at {}", path.display()))?;
        let mut log = Log::default();
        log.read_lanes(&reader, state_dir, store.is_some())?;
        log.read_hooks(&reader)?;
        log.read_guards(&reader)?;
        log.read_refusals_before_there_were_guards(&reader)?;
        log.read_builds_of_lanes(&reader)?;
        if store.is_some() {
            log.checks_offered = checks_offered(&reader)?;
            log.read_first_looks(&reader)?;
        }
        log.reader = Some(reader);
        Ok(log)
    }

    fn read_lanes(
        &mut self,
        reader: &Reader,
        state_dir: &Path,
        has_store: bool,
    ) -> anyhow::Result<()> {
        let state_dir = state_dir.canonicalize()?;
        let mut runs: BTreeMap<i64, Run> = BTreeMap::new();
        for name in [STARTED].into_iter().chain(ENDED) {
            for row in reader.events(&named(name))? {
                let Some(SessionKey::OfUnit {
                    unit,
                    attempt,
                    job: Some(job),
                }) = session_of(&row.fields)
                else {
                    continue;
                };
                let run = runs.entry(job).or_default();
                run.unit = unit;
                run.attempt = attempt;
                run.session = text(&row.fields, "session").or(run.session.take());
                run.app = text(&row.fields, "provider")
                    .map(|provider| app_of(&provider).to_owned())
                    .or(run.app.take());
                if name == STARTED {
                    run.started_at = Some(at(&row)?);
                    run.started_as = row.fields["effect"].as_i64();
                    run.start = tree_at_start(&row.fields).or(run.start.take());
                    run.workspace = u32::try_from(attempt)
                        .ok()
                        .map(|attempt| lane::work_tree(&state_dir, wf::UnitId(unit), attempt));
                    continue;
                }
                run.is_a_review = name == REVIEW_ENDED;
                run.ended_at = Some(at(&row)?);
                run.effect = row.fields["effect"].as_i64();
                run.model = text(&row.fields, "reported_model");
                run.workspace = text(&row.fields, "workspace")
                    .map(PathBuf::from)
                    .or(run.workspace.take());
                run.calls = row.fields["tool_calls"].as_u64();
                let answer = text(&row.fields, "said").or(text(&row.fields, "reviewed"));
                run.answered = answer.is_some_and(|answer| {
                    matches!(
                        answer.as_str(),
                        "done"
                            | "cant"
                            | "needs"
                            | "hands_back"
                            | "waits"
                            | "pass"
                            | "fix"
                            | "another_approach"
                    )
                });
            }
        }
        end_with_their_jobs(&mut runs, reader, has_store)?;
        for (job, run) in runs {
            match run.session.clone() {
                Some(session) => {
                    self.lanes.entry(session).or_default().insert(job, run);
                }
                None => {
                    self.lane_sessions_without_an_id += 1;
                    self.last_of_those_without_an_id.push(run.last_known());
                }
            }
        }
        Ok(())
    }

    fn read_hooks(&mut self, reader: &Reader) -> anyhow::Result<()> {
        for row in reader.query(HOOKS_HEARD)?.rows {
            if let [Value::String(session)] = row.as_slice() {
                let heard = self.heard.entry(session.clone()).or_default();
                heard.guards.get_or_insert_default();
                heard.guides.get_or_insert_default();
            }
        }
        for row in reader.query(HOOK_ANSWERS)?.rows {
            let [
                Value::String(session),
                Value::String(handler),
                Value::String(answered),
            ] = row.as_slice()
            else {
                continue;
            };
            let heard = self.heard.entry(session.clone()).or_default();
            if COUNTED_BY_WHAT_THEY_GAVE.contains(&handler.as_str()) {
                continue;
            }
            match answered.as_str() {
                REFUSED => count(&mut heard.guards, handler),
                TOLD_THE_AGENT => count(&mut heard.guides, handler),
                _ => {}
            }
        }
        for row in reader.events(&named(GUIDE_GIVEN))? {
            if let Some((session, guide)) =
                text(&row.fields, "session").zip(text(&row.fields, "guide"))
            {
                count(&mut self.heard.entry(session).or_default().guides, &guide);
            }
        }
        Ok(())
    }

    fn read_guards(&mut self, reader: &Reader) -> anyhow::Result<()> {
        let only_watched = |row: &EventRow| row.fields["watching"] == true;
        for row in reader.events(&named(GUARD_FIRED))? {
            if only_watched(&row) {
                continue;
            }
            if let Some((session, guard)) =
                text(&row.fields, "session").zip(text(&row.fields, "guard"))
            {
                count(&mut self.heard.entry(session).or_default().guards, &guard);
            }
        }
        Ok(())
    }

    fn read_refusals_before_there_were_guards(&mut self, reader: &Reader) -> anyhow::Result<()> {
        for row in reader.events(&named(REFUSED_BEFORE_THERE_WERE_GUARDS))? {
            let field = |name: &str| row.fields[name].as_i64();
            let of_its_attempt = || {
                self.lanes.iter().flat_map(|(session, runs)| {
                    runs.values()
                        .filter(|run| {
                            Some(run.unit) == field("unit") && Some(run.attempt) == field("attempt")
                        })
                        .map(move |run| (session, run))
                })
            };
            let its_own = of_its_attempt()
                .find(|(_, run)| run.effect.is_some() && run.effect == field("effect"))
                .map(|(session, _)| session.clone());
            match its_own {
                Some(session) => count(
                    &mut self.heard.entry(session).or_default().guards,
                    GUARD_THAT_REFUSES_IT_NOW,
                ),
                None => {
                    let may_be: Vec<String> = of_its_attempt()
                        .filter(|(_, run)| run.effect.is_none())
                        .map(|(session, _)| session.clone())
                        .collect();
                    self.may_have_been_refused.extend(may_be);
                }
            }
        }
        Ok(())
    }

    fn read_builds_of_lanes(&mut self, reader: &Reader) -> anyhow::Result<()> {
        let mut builds: HashMap<Step, String> = HashMap::new();
        for row in reader.query(BUILDS_OF_LANES)?.rows {
            if let [unit, attempt, effect, Value::String(build)] = row.as_slice()
                && let (Some(unit), Some(attempt), Some(effect)) =
                    (unit.as_i64(), attempt.as_i64(), effect.as_i64())
            {
                builds
                    .entry((unit, attempt, effect))
                    .or_insert_with(|| build.clone());
            }
        }
        for (session, runs) in &self.lanes {
            let first = runs.values().next();
            let step = first.and_then(|run| {
                let effect = run.started_as.or(run.effect)?;
                Some((run.unit, run.attempt, effect))
            });
            if let Some(build) = step.and_then(|step| builds.get(&step)) {
                self.builds.insert(session.clone(), build.clone());
            }
        }
        Ok(())
    }

    fn read_first_looks(&mut self, reader: &Reader) -> anyhow::Result<()> {
        if !store_has(reader, FIRST_LOOK)? {
            return Ok(());
        }
        for row in reader.query(BUILDS_OF_OPENED)?.rows {
            if let [Value::String(session), Value::String(build)] = row.as_slice() {
                self.builds
                    .entry(session.clone())
                    .or_insert_with(|| build.clone());
            }
        }
        let mut uncommitted: HashMap<i64, Vec<String>> = HashMap::new();
        for row in reader.query(FOUND_UNCOMMITTED)?.rows {
            if let [look, Value::String(path)] = row.as_slice()
                && let Some(look) = look.as_i64()
            {
                uncommitted.entry(look).or_default().push(path.clone());
            }
        }
        let looks = format!("{FIRST_LOOKS}('{}', '{}')", App::ClaudeCode, App::Codex);
        for row in reader.query(&looks)?.rows {
            if let [
                look,
                Value::String(session),
                Value::String(work_tree),
                head,
                may_miss_some,
            ] = row.as_slice()
                && let Some(look) = look.as_i64()
            {
                let start = Start {
                    commit: head.as_str().map(str::to_owned),
                    uncommitted: uncommitted.remove(&look).unwrap_or_default(),
                    may_miss_some: may_miss_some.as_i64() != Some(0),
                };
                self.first_looks
                    .entry(session.clone())
                    .or_default()
                    .push((PathBuf::from(work_tree), start));
            }
        }
        Ok(())
    }

    fn first_run(&self, session: &str) -> Option<&Run> {
        self.lanes.get(session)?.values().next()
    }

    pub(crate) fn commits_started_at(&self) -> impl Iterator<Item = &str> {
        let of_lanes = self
            .lanes
            .keys()
            .filter_map(|session| self.first_run(session)?.start.as_ref());
        let of_opened = self.first_looks.values().flatten().map(|(_, start)| start);
        of_lanes
            .chain(of_opened)
            .filter_map(|start| start.commit.as_deref())
    }

    pub(crate) fn start_of(&self, session: &str, folder: Option<&Path>) -> Option<&Start> {
        if let Some(run) = self.first_run(session) {
            return run.start.as_ref();
        }
        let folder = folder?;
        let still_there = folder.is_dir().then(|| WorkTree::around(folder)).flatten();
        self.first_looks
            .get(session)?
            .iter()
            .filter(|(work_tree, _)| match &still_there {
                Some(tree) => tree.folder() == work_tree,
                None => folder.starts_with(work_tree),
            })
            .max_by_key(|(work_tree, _)| work_tree.components().count())
            .map(|(_, start)| start)
    }

    pub(crate) fn server_build_of(&self, session: &str) -> Option<String> {
        self.builds.get(session).cloned()
    }

    pub(crate) fn lane_sessions(&self) -> impl Iterator<Item = (&str, Vec<PathBuf>)> {
        self.lanes.iter().map(|(session, runs)| {
            let workspaces = runs.values().filter_map(|run| run.workspace.clone());
            (session.as_str(), workspaces.collect())
        })
    }

    pub(crate) fn lane_sessions_of_claude_code(&self) -> impl Iterator<Item = (&str, Timestamp)> {
        self.lanes.iter().filter_map(|(session, runs)| {
            let last = runs
                .values()
                .filter(|run| run.app.as_deref() == Some(CLAUDE_CODE))
                .filter_map(|run| run.ended_at.max(run.started_at))
                .max()?;
            Some((session.as_str(), last))
        })
    }

    pub(crate) fn lane_sessions_since(&self, since: Timestamp) -> impl Iterator<Item = &str> {
        let ran_since = move |run: &Run| Run::may_have_run_since(run.last_known(), since);
        self.lanes
            .iter()
            .filter(move |(_, runs)| runs.values().any(ran_since))
            .map(|(session, _)| session.as_str())
    }

    pub(crate) fn lane_sessions_without_an_id_since(&self, since: Timestamp) -> usize {
        self.last_of_those_without_an_id
            .iter()
            .filter(|last| Run::may_have_run_since(**last, since))
            .count()
    }

    pub(crate) fn work_trees(&self) -> impl Iterator<Item = PathBuf> {
        let of_lanes = self.lane_sessions().flat_map(|(_, workspaces)| workspaces);
        let looked_at = self.first_looks.values().flatten();
        of_lanes.chain(looked_at.map(|(work_tree, _)| work_tree.clone()))
    }

    pub(crate) fn recorded_checkouts(&self) -> CheckoutsThen {
        CheckoutsThen::new(self.work_trees(), [])
    }

    pub(crate) fn has_a_lane_session(&self, session: &str) -> bool {
        self.lanes.contains_key(session)
    }

    pub(crate) fn session_of_job(&self, job: i64) -> Option<&str> {
        self.lanes
            .iter()
            .find(|(_, runs)| runs.contains_key(&job))
            .map(|(session, _)| session.as_str())
    }

    pub(crate) fn whose(&self, session: &str) -> Of {
        match self.lanes.get(session) {
            None => Of::SomeoneOpened,
            Some(runs) if runs.values().all(|run| run.is_a_review) => Of::AReviewer,
            Some(_) => Of::ALane,
        }
    }

    pub(crate) fn add_to(&self, facts: &mut Facts) {
        if let Some(run) = self
            .lanes
            .get(&facts.session)
            .and_then(|runs| runs.values().next())
        {
            facts.started_by = Some(StartedBy::Lane {
                unit: run.unit,
                attempt: run.attempt,
            });
        }
        if let Some(heard) = self.heard.get(&facts.session) {
            facts.guards = heard
                .guards
                .clone()
                .filter(|_| !self.may_have_been_refused.contains(&facts.session));
            facts.guides = heard.guides.clone();
        }
    }

    pub(crate) fn facts_of(
        &self,
        sessions: &[&str],
        named: &NamedChecks,
    ) -> anyhow::Result<Vec<Facts>> {
        let Some(reader) = &self.reader else {
            return Ok(Vec::new());
        };
        let wanted: Vec<(&str, &BTreeMap<i64, Run>)> = sessions
            .iter()
            .filter_map(|session| Some((*session, self.lanes.get(*session)?)))
            .collect();
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let jobs = wanted.iter().flat_map(|(_, runs)| runs.keys());
        let calls = calls_of(reader, jobs)?;
        let answers = answers_of_checks(reader)?;
        Ok(wanted
            .into_iter()
            .map(|(session, runs)| {
                let mut facts = facts_in_log(session, runs, &calls, &answers, named);
                self.add_to(&mut facts);
                facts
            })
            .collect())
    }
}

fn tree_at_start(fields: &Value) -> Option<Start> {
    Some(Start {
        commit: Some(text(fields, "commit")?),
        uncommitted: serde_json::from_str(fields["uncommitted_files"].as_str()?).ok()?,
        may_miss_some: false,
    })
}

fn end_with_their_jobs(
    runs: &mut BTreeMap<i64, Run>,
    reader: &Reader,
    has_store: bool,
) -> anyhow::Result<()> {
    let without_an_end: Vec<String> = runs
        .iter()
        .filter(|(_, run)| run.ended_at.is_none())
        .map(|(job, _)| job.to_string())
        .collect();
    let jobs = without_an_end.join(", ");
    if has_store {
        let still_run = reader.query(&format!(
            "SELECT id FROM state.job WHERE ended_at IS NULL AND id IN ({jobs})"
        ))?;
        for row in still_run.rows {
            if let Some(run) = row
                .first()
                .and_then(Value::as_i64)
                .and_then(|job| runs.get_mut(&job))
            {
                run.job_still_runs = true;
            }
        }
    }
    let ended = reader.query(&format!(
        "SELECT json_extract(fields, '$.id'), at FROM event
         WHERE name = 'job.ended' AND json_extract(fields, '$.id') IN ({jobs})"
    ))?;
    for row in ended.rows {
        if let [job, at] = row.as_slice()
            && let Some(run) = job.as_i64().and_then(|job| runs.get_mut(&job))
            && let Some(at) = at.as_i64()
        {
            run.ended_at = Some(from_micros(at)?);
        }
    }
    Ok(())
}

fn checks_offered(reader: &Reader) -> anyhow::Result<Vec<Vec<String>>> {
    let mut commands = Vec::new();
    for row in reader.query(CHECKS_OFFERED)?.rows {
        if let [Value::String(offered)] = row.as_slice()
            && let Ok(offered) = serde_json::from_str::<Vec<Offered>>(offered)
        {
            commands.extend(offered.into_iter().map(|offered| offered.command));
        }
    }
    Ok(commands)
}

fn calls_of<'a>(
    reader: &Reader,
    jobs: impl Iterator<Item = &'a i64>,
) -> anyhow::Result<HashMap<i64, Vec<CallMade>>> {
    let jobs: Vec<String> = jobs.map(i64::to_string).collect();
    let rows = reader.query(&format!(
        "SELECT json_extract(fields, '$.job'), json_extract(fields, '$.tool'), json_extract(fields, '$.input')
         FROM event WHERE name IN ('session.tool', 'review.tool')
           AND json_extract(fields, '$.job') IN ({}) ORDER BY id",
        jobs.join(", ")
    ))?;
    let mut calls: HashMap<i64, Vec<CallMade>> = HashMap::new();
    for row in rows.rows {
        if let [job, Value::String(tool), Value::String(input)] = row.as_slice()
            && let Some(job) = job.as_i64()
        {
            calls.entry(job).or_default().push(CallMade {
                tool: tool.clone(),
                input: input.clone(),
            });
        }
    }
    Ok(calls)
}

type Step = (i64, i64, i64);
type AnswersOfChecks = HashMap<Step, Vec<(String, Option<CheckAnswer>)>>;

fn answers_of_checks(reader: &Reader) -> anyhow::Result<AnswersOfChecks> {
    let mut answers = AnswersOfChecks::new();
    for row in reader.events(&named(CHECK_TRIED))? {
        let field = |name: &str| row.fields[name].as_i64();
        if let (Some(unit), Some(attempt), Some(effect), Some(check)) = (
            field("unit"),
            field("attempt"),
            field("effect"),
            text(&row.fields, "check"),
        ) {
            let answer = text(&row.fields, "verdict")
                .and_then(|verdict| CheckAnswer::of_logged(&verdict, field("job")));
            answers
                .entry((unit, attempt, effect))
                .or_default()
                .push((check, answer));
        }
    }
    Ok(answers)
}

#[derive(Default)]
struct SeenInCalls {
    edits: Option<u64>,
    checks_in_shell: Option<u64>,
}

fn seen_in_calls(run: &Run, calls: &[CallMade], named: &NamedChecks) -> SeenInCalls {
    if run.calls != u64::try_from(calls.len()).ok() {
        return SeenInCalls::default();
    }
    let mut seen = SeenInCalls {
        edits: Some(0),
        checks_in_shell: Some(0),
    };
    for call in calls {
        let command = (call.tool == BASH_TOOL).then_some(call.input.as_str());
        let may_be_cut =
            command.is_some_and(|text| text.chars().count() >= lane::BASH_COMMAND_CHARS);
        let edit = edits(&call.tool, command, run.workspace.as_deref());
        let checks = command.map_or(0, |command| named.run_by(command, None).len());
        seen.edits = seen
            .edits
            .filter(|_| edit || !may_be_cut)
            .map(|edits| edits + u64::from(edit));
        seen.checks_in_shell = seen
            .checks_in_shell
            .filter(|_| !may_be_cut)
            .map(|run| run + checks as u64);
    }
    seen
}

fn facts_in_log(
    session: &str,
    runs: &BTreeMap<i64, Run>,
    calls: &HashMap<i64, Vec<CallMade>>,
    answers: &AnswersOfChecks,
    named: &NamedChecks,
) -> Facts {
    let seen: Vec<SeenInCalls> = runs
        .iter()
        .map(|(job, run)| seen_in_calls(run, calls.get(job).map_or(&[], Vec::as_slice), named))
        .collect();
    let last = runs.values().next_back();
    let checks_in_shell = sum_if_all_known(seen.iter().map(|seen| seen.checks_in_shell));
    let steps: Option<Vec<Step>> = runs
        .values()
        .map(|run| Some((run.unit, run.attempt, run.effect?)))
        .collect();
    let checks = checks_in_shell.zip(steps).map(|(in_shell, mut steps)| {
        steps.dedup();
        let mut tally = Tally::default();
        for (check, answer) in steps.iter().filter_map(|step| answers.get(step)).flatten() {
            let of = CheckInTree {
                check: check.clone(),
                tree: None,
            };
            tally.asked(of, *answer);
        }
        for _ in 0..in_shell {
            tally.ended(Outcome::Unknown);
        }
        tally.checks()
    });
    let models: Option<Vec<String>> = runs.values().map(|run| run.model.clone()).collect();
    Facts {
        session: session.to_owned(),
        started_by: None,
        app: last
            .and_then(|run| run.app.clone())
            .unwrap_or_else(|| String::from("unknown")),
        models: models.map(|models| {
            let mut distinct: Vec<String> = Vec::new();
            for model in models {
                if !distinct.contains(&model) {
                    distinct.push(model);
                }
            }
            distinct
        }),
        first_event: runs.values().next().and_then(|run| run.started_at),
        last_event: last.and_then(|run| run.ended_at),
        calls: sum_if_all_known(runs.values().map(|run| run.calls)),
        failed_calls: None,
        edits: sum_if_all_known(seen.iter().map(|seen| seen.edits)),
        checks,
        guards: None,
        guides: None,
        harness: None,
        ended: last.and_then(|run| match (run.ended_at, run.answered) {
            (None, _) => run.job_still_runs.then_some(Ended::StillOpen),
            (Some(_), true) => Some(Ended::AfterAnAnswer),
            (Some(_), false) => None,
        }),
        read_from: Source::Log,
        broken_lines: None,
        formats: None,
        unknown_items: None,
        derived_as: DerivedAs::now(named),
    }
}
