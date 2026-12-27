use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::path::Path;

use machines::Machine;
use machines::owner_view::{Event, State};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use store::{Change, Transition};
use tracker::{FACTORY_ACTOR, OWNER_ACTOR, is_label_name};
use wf::anyhow::{self, Context};
use wf::{Gh, Timestamp, UnitId, UnitState, json};

use crate::correction_comments::Comments;
use crate::free_text::{FreeText, Places};
use crate::grouped::{Goal, Goals};
use crate::listing::Listing;
use crate::replies::{Note, Reply};
use crate::work::{UnitWork, Work, opened};

#[derive(Debug, thiserror::Error)]
pub enum ViewError {
    #[error("the text of {0} is blank: say it in words")]
    Blank(&'static str),
    #[error(
        "the issue list read at {read_at} has no goal #{number}: goals list shows the ones there are, and goals refresh reads the issues again"
    )]
    NoSuchGoal { number: u64, read_at: Timestamp },
    #[error("#{number} is not a goal but an issue of {goal}: give the goal's number")]
    IssueOfAGoal { number: u64, goal: String },
    #[error(
        "#{number} is a goal in another repo, {url}: the operator's view is kept only for goals in this one"
    )]
    Elsewhere { number: u64, url: String },
    #[error(
        "--also names #{0}, the goal being corrected: give another goal's number, or leave it out"
    )]
    AlsoItself(u64),
    #[error(
        "{0:?} is not a mistake's name: use lowercase letters, digits and dashes, starting with a letter or digit, such as scope-narrowed, and not the word all"
    )]
    BadMistakeName(String),
    #[error(
        "no correction names the mistake {name} yet: give {}, or add --new-mistake to start a new name", in_use(.used)
    )]
    UnusedMistake { name: String, used: Vec<String> },
}

fn in_use(used: &[String]) -> String {
    if used.is_empty() {
        String::from("no --mistake, since no name is in use")
    } else {
        format!("one of the names in use ({})", used.join(", "))
    }
}

fn goal_numbers(numbers: &[u64]) -> String {
    numbers
        .iter()
        .map(|goal| format!("#{goal}"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MistakeName {
    InUse,
    MayBeNew,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remark<Text = String> {
    pub misunderstood: Text,
    pub wanted: Option<Text>,
    pub issue: Option<u64>,
    pub mistake: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Correction<Text = String> {
    pub by: String,
    pub at: Timestamp,
    #[serde(flatten)]
    pub recorded: OnGoal<Text>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnGoal<Text = String> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    #[serde(flatten)]
    pub remark: Remark<Text>,
    pub extended_from: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Seen {
    pub goal: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
    pub already: bool,
    pub closed: Vec<Correction>,
}

#[derive(Debug, Default)]
struct Recorded {
    state: Option<State>,
    last: i64,
    open: Vec<Correction>,
    sees: Vec<i64>,
    corrections: Vec<(i64, Correction)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Judged {
    NotSince,
    Corrected { by: i64 },
    Seen { corrected_first: Option<i64> },
}

impl Judged {
    pub(crate) fn corrected_by(self) -> Option<i64> {
        match self {
            Judged::NotSince => None,
            Judged::Corrected { by } => Some(by),
            Judged::Seen { corrected_first } => corrected_first,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct OwnerViews {
    by_goal: BTreeMap<u64, Recorded>,
    done_by: BTreeMap<UnitId, i64>,
}

fn one_line(text: impl Display) -> String {
    text.to_string()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl Remark {
    pub(crate) fn checked(self) -> Result<Remark, ViewError> {
        for (flag, text) in [
            ("--misunderstood", Some(&self.misunderstood)),
            ("--wanted", self.wanted.as_ref()),
        ] {
            if text.is_some_and(|text| text.trim().is_empty()) {
                return Err(ViewError::Blank(flag));
            }
        }
        if let Some(name) = self.mistake.as_ref().filter(|name| !is_label_name(name)) {
            return Err(ViewError::BadMistakeName(name.clone()));
        }
        Ok(self)
    }
}

impl Correction {
    pub(crate) fn told(&self, places: &Places) -> Correction<FreeText> {
        let told = |text: &String| FreeText::of(text, places);
        let remark = &self.recorded.remark;
        Correction {
            by: self.by.clone(),
            at: self.at,
            recorded: OnGoal {
                id: self.recorded.id.clone(),
                reply: self.recorded.reply.clone(),
                remark: Remark {
                    misunderstood: told(&remark.misunderstood),
                    wanted: remark.wanted.as_ref().map(told),
                    issue: remark.issue,
                    mistake: remark.mistake.clone(),
                },
                extended_from: self.recorded.extended_from,
            },
        }
    }
}

impl<Text: Display> Correction<Text> {
    pub fn words(&self) -> String {
        let OnGoal {
            remark,
            extended_from,
            ..
        } = &self.recorded;
        let mut words = format!("misunderstood: {}", one_line(&remark.misunderstood));
        if let Some(wanted) = &remark.wanted {
            words.push_str(&format!("; wanted: {}", one_line(wanted)));
        }
        if let Some(issue) = remark.issue {
            words.push_str(&format!("; issue #{issue}"));
        }
        if let Some(mistake) = &remark.mistake {
            words.push_str(&format!("; mistake: {mistake}"));
        }
        if let Some(goal) = extended_from {
            words.push_str(&format!("; extended from goal #{goal}"));
        }
        format!("{words} (recorded by {} at {})", self.by, self.at)
    }
}

impl Seen {
    pub fn words(&self) -> String {
        let goal = self.goal;
        match (self.already, self.closed.len()) {
            (true, 0) => format!("Goal #{goal} was already seen, and nothing landed since"),
            (false, 0) => format!("Goal #{goal} is seen"),
            (_, 1) => format!("Goal #{goal} is seen, which closed 1 correction"),
            (_, more) => format!("Goal #{goal} is seen, which closed {more} corrections"),
        }
    }
}

impl Recorded {
    fn of(history: Vec<Transition>) -> Result<Recorded, store::Error> {
        let mut recorded = Recorded::default();
        for moved in history {
            let corrupt = |column: &'static str, value: String| store::Error::Corrupt {
                table: "transition",
                id: moved.id,
                column,
                value,
            };
            let event: Event = moved
                .event
                .parse()
                .map_err(|_| corrupt("event", moved.event.clone()))?;
            let to: State = moved
                .to
                .parse()
                .map_err(|_| corrupt("to_state", moved.to.clone()))?;
            match event {
                Event::See => {
                    recorded.open.clear();
                    recorded.sees.push(moved.id);
                }
                Event::Correct => {
                    let correction = Correction {
                        by: moved.actor,
                        at: moved.at,
                        recorded: serde_json::from_value(moved.detail.clone())
                            .map_err(|_| corrupt("detail", moved.detail.to_string()))?,
                    };
                    recorded.open.push(correction.clone());
                    recorded.corrections.push((moved.id, correction));
                }
                Event::Change => {}
            }
            recorded.state = Some(to);
            recorded.last = moved.id;
        }
        Ok(recorded)
    }
}

impl OwnerViews {
    pub(crate) fn read(conn: &Connection) -> Result<OwnerViews, store::Error> {
        let mut views = OwnerViews::default();
        let goals: Vec<i64> = conn
            .prepare("SELECT DISTINCT subject FROM transition WHERE machine = ?1")?
            .query_map([State::NAME], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        for goal in goals {
            let recorded = Recorded::of(store::transitions(conn, State::NAME, goal)?)?;
            views.by_goal.insert(goal.unsigned_abs(), recorded);
        }
        views.done_by = conn
            .prepare(
                "SELECT subject, max(id) FROM transition WHERE machine = ?1 AND to_state = ?2 GROUP BY subject",
            )?
            .query_map(
                params![UnitState::NAME, UnitState::Done.to_string()],
                |row| Ok((UnitId(row.get(0)?), row.get(1)?)),
            )?
            .collect::<Result<_, _>>()?;
        Ok(views)
    }

    fn recorded(&self, goal: u64) -> State {
        self.by_goal
            .get(&goal)
            .and_then(|recorded| recorded.state)
            .unwrap_or(State::INITIAL)
    }

    fn changed_to(&self, goal: &Goal) -> Option<State> {
        let last = self.by_goal.get(&goal.number)?.last;
        goal.issues
            .iter()
            .flat_map(|issue| &issue.units)
            .any(|work| {
                self.done_by
                    .get(&work.unit)
                    .is_some_and(|done| *done > last)
            })
            .then(|| self.recorded(goal.number).on(Event::Change))
            .flatten()
    }

    pub(crate) fn view(&self, goal: &Goal) -> State {
        self.changed_to(goal)
            .unwrap_or_else(|| self.recorded(goal.number))
    }

    pub(crate) fn open_corrections(&self, goal: u64) -> &[Correction] {
        self.by_goal
            .get(&goal)
            .map_or(&[], |recorded| recorded.open.as_slice())
    }

    pub(crate) fn open_with_their_transitions(
        &self,
        goal: &Goal,
    ) -> impl Iterator<Item = (i64, &Correction)> {
        self.by_goal
            .get(&goal.number)
            .filter(|_| !goal.elsewhere())
            .into_iter()
            .flat_map(|recorded| {
                let last_seen = recorded.sees.last();
                recorded
                    .corrections
                    .iter()
                    .filter(move |(id, _)| last_seen.is_none_or(|seen| id > seen))
            })
            .map(|(id, correction)| (*id, correction))
    }

    pub(crate) fn corrected_after(&self, goal: &Goal, transition: i64) -> bool {
        self.open_with_their_transitions(goal)
            .any(|(id, _)| id > transition)
    }

    pub(crate) fn landed_after(&self, transition: i64, units: &[UnitWork]) -> bool {
        units.iter().any(|work| {
            work.landed_commit.is_some()
                && self
                    .done_by
                    .get(&work.unit)
                    .is_some_and(|done| *done > transition)
        })
    }

    pub(crate) fn corrections(&self, goal: u64) -> impl Iterator<Item = &Correction> {
        self.by_goal
            .get(&goal)
            .into_iter()
            .flat_map(|recorded| &recorded.corrections)
            .map(|(_, correction)| correction)
    }

    pub(crate) fn all_corrections(&self) -> impl Iterator<Item = (u64, &Correction)> {
        self.by_goal.keys().flat_map(|goal| {
            self.corrections(*goal)
                .map(|correction| (*goal, correction))
        })
    }

    pub(crate) fn goals_by_mistake(&self) -> BTreeMap<&str, BTreeSet<u64>> {
        let mut goals: BTreeMap<&str, BTreeSet<u64>> = BTreeMap::new();
        for (goal, correction) in self.all_corrections() {
            if let Some(mistake) = &correction.recorded.remark.mistake {
                goals.entry(mistake).or_default().insert(goal);
            }
        }
        goals
    }

    fn refuse_unused(&self, mistake: &str) -> Result<(), ViewError> {
        let used = self.goals_by_mistake();
        if used.contains_key(mistake) {
            return Ok(());
        }
        Err(ViewError::UnusedMistake {
            name: mistake.to_owned(),
            used: used.into_keys().map(str::to_owned).collect(),
        })
    }

    pub(crate) fn judged_since_done(&self, goal: u64, unit: UnitId) -> Judged {
        let (Some(recorded), Some(done)) = (self.by_goal.get(&goal), self.done_by.get(&unit))
        else {
            return Judged::NotSince;
        };
        let seen = recorded.sees.iter().find(|see| *see > done);
        let corrected = recorded
            .corrections
            .iter()
            .map(|(id, _)| id)
            .find(|id| *id > done);
        match (seen, corrected) {
            (None, None) => Judged::NotSince,
            (None, Some(id)) => Judged::Corrected { by: *id },
            (Some(see), corrected) => Judged::Seen {
                corrected_first: corrected.filter(|id| *id < see).copied(),
            },
        }
    }
}

impl Goals {
    fn kept_here(&self, number: u64) -> Result<&Goal, ViewError> {
        let numbered = || self.goals.iter().filter(|goal| goal.number == number);
        if let Some(goal) = numbered().find(|goal| !goal.elsewhere()) {
            return Ok(goal);
        }
        let holds = |goal: &&Goal| goal.issues.iter().any(|issue| issue.number == number);
        if let Some(goal) = self.goals.iter().find(holds) {
            return Err(ViewError::IssueOfAGoal {
                number,
                goal: goal.name(),
            });
        }
        Err(match numbered().next() {
            Some(goal) => ViewError::Elsewhere {
                number,
                url: goal.url.clone(),
            },
            None => ViewError::NoSuchGoal {
                number,
                read_at: self.read_at,
            },
        })
    }
}

fn moves(
    change: &mut Change<'_>,
    goal: u64,
    from: State,
    event: Event,
    actor: &str,
    detail: wf::Value,
    now: Timestamp,
) -> anyhow::Result<()> {
    let note = match event {
        Event::See | Event::Correct => "",
        Event::Change => "a unit of the goal is done since",
    };
    change.transition(i64::try_from(goal)?, from, event, actor, note, detail, now)?;
    Ok(())
}

fn settle(change: &mut Change<'_>, goals: &Goals, now: Timestamp) -> anyhow::Result<OwnerViews> {
    let views = OwnerViews::read(change.sql())?;
    for goal in goals.goals.iter().filter(|goal| !goal.elsewhere()) {
        if views.changed_to(goal).is_some() {
            let from = views.recorded(goal.number);
            moves(
                change,
                goal.number,
                from,
                Event::Change,
                FACTORY_ACTOR,
                json!({}),
                now,
            )?;
        }
    }
    Ok(OwnerViews::read(change.sql())?)
}

pub fn record_changes(state_dir: &Path, listing: &Listing, now: Timestamp) -> anyhow::Result<()> {
    let mut store = opened(state_dir)?;
    let goals = Goals::of(
        listing,
        &Work::of(&mut store)?,
        &Places::of(state_dir, None)?,
    );
    let mut change = store.change()?;
    settle(&mut change, &goals, now)?;
    change.commit()?;
    Ok(())
}

pub fn open_corrections(
    state_dir: &Path,
    gh: &Gh,
    root: &Path,
    repo: &str,
    goal: u64,
) -> anyhow::Result<Vec<Correction>> {
    let history = opened(state_dir)?.transitions(State::NAME, i64::try_from(goal)?)?;
    Comments { gh, root, repo }.open(goal, Recorded::of(history)?.open, false)
}

pub struct OwnerView<'a> {
    state_dir: &'a Path,
    listing: &'a Listing,
    now: Timestamp,
    comments: Option<Comments<'a>>,
    reply: Option<String>,
}

impl<'a> OwnerView<'a> {
    pub fn local(state_dir: &'a Path, listing: &'a Listing, now: Timestamp) -> Self {
        Self {
            state_dir,
            listing,
            now,
            comments: None,
            reply: None,
        }
    }

    pub fn with_reply(mut self, reply: Option<String>) -> anyhow::Result<Self> {
        if let Some(url) = &reply {
            Reply::check(self.state_dir, url)?;
        }
        self.reply = reply;
        Ok(self)
    }

    pub fn on_github(mut self, gh: &'a Gh, root: &'a Path) -> Self {
        self.comments = Some(Comments {
            gh,
            root,
            repo: &self.listing.repo,
        });
        self
    }

    fn goals(&self, work: &Work) -> anyhow::Result<Goals> {
        Ok(Goals::of(
            self.listing,
            work,
            &Places::of(self.state_dir, None)?,
        ))
    }

    pub fn see(&self, numbers: &BTreeSet<u64>) -> anyhow::Result<Vec<Seen>> {
        let mut store = opened(self.state_dir)?;
        let work = Work::of(&mut store)?;
        let goals = self.goals(&work)?;
        for number in numbers {
            goals.kept_here(*number)?;
        }
        let mut seen = Vec::new();
        for &goal in numbers {
            let local = work.owner_views.open_corrections(goal).to_vec();
            let closed = match &self.comments {
                Some(comments) => comments.open(goal, local, true)?,
                None => local,
            };
            seen.push(Seen {
                goal,
                reply: self.reply.clone(),
                already: work.owner_views.view(goals.kept_here(goal)?) == State::Seen,
                closed,
            });
        }
        let mut change = store.change()?;
        let views = settle(&mut change, &goals, self.now)?;
        let mut already_seen = BTreeSet::new();
        for &goal in numbers {
            let from = views.recorded(goal);
            if from == State::Seen {
                already_seen.insert(views.by_goal[&goal].last);
            } else {
                let detail = match &self.reply {
                    Some(url) => json!({"reply": url}),
                    None => json!({}),
                };
                moves(
                    &mut change,
                    goal,
                    from,
                    Event::See,
                    OWNER_ACTOR,
                    detail,
                    self.now,
                )?;
            }
        }
        change.commit()?;
        if let Some(url) = &self.reply
            && !already_seen.is_empty()
        {
            Note::AlreadySeen {
                at: self.now,
                transitions: already_seen,
            }
            .keep(self.state_dir, url)?;
        }
        Ok(seen)
    }

    pub fn correct(
        &self,
        number: u64,
        also: &BTreeSet<u64>,
        remark: Remark,
        named: MistakeName,
    ) -> anyhow::Result<Correction> {
        let remark = remark.checked()?;
        if also.contains(&number) {
            return Err(ViewError::AlsoItself(number).into());
        }
        let mut store = opened(self.state_dir)?;
        let work = Work::of(&mut store)?;
        let goals = self.goals(&work)?;
        let targets: Vec<_> = std::iter::once(number)
            .chain(also.iter().copied())
            .collect();
        for &goal in &targets {
            goals.kept_here(goal)?;
        }
        if let (Some(mistake), MistakeName::InUse) = (&remark.mistake, named) {
            work.owner_views.refuse_unused(mistake)?;
        }
        let by = match &self.comments {
            Some(comments) => comments.writer()?,
            None => OWNER_ACTOR.to_owned(),
        };
        let mut recorded = OnGoal {
            reply: self.reply.clone(),
            id: self
                .comments
                .as_ref()
                .map(|_| uuid::Uuid::now_v7().to_string()),
            remark,
            extended_from: None,
        };
        for (index, &goal) in targets.iter().enumerate() {
            recorded.extended_from = (goal != number).then_some(number);
            let detail = serde_json::to_value(&recorded)?;
            if let (Some(comments), Some(id)) = (&self.comments, &recorded.id) {
                comments.post(goal, id, &recorded).with_context(|| {
                    let already = if index == 0 {
                        String::new()
                    } else {
                        format!("Already corrected {}. ", goal_numbers(&targets[..index]))
                    };
                    format!(
                        "{already}Could not confirm the post on #{goal}. Check #{goal} on GitHub before you retry only {}",
                        goal_numbers(&targets[index..])
                    )
                })?;
            }
            let mut change = store.change()?;
            let views = settle(&mut change, &goals, self.now)?;
            let from = views.recorded(goal);
            moves(
                &mut change,
                goal,
                from,
                Event::Correct,
                &by,
                detail,
                self.now,
            )?;
            change.commit()?;
        }
        recorded.extended_from = None;
        Ok(Correction {
            by,
            at: self.now,
            recorded,
        })
    }
}
