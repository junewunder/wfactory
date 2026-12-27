use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use tracker::{Blocker, Question, QuestionOption, StuckUnit, WaitGraph};
use wf::UnitId;

use crate::free_text::FreeText;
use crate::grouped::{Goal, GoalIssue, Goals};
use crate::names::{Name, Names, issue_id};

const NOTHING: &str = "Nothing needs the operator: no question is open and no unit is stuck";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeedsTheOwner {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unrecorded_replies: usize,
    pub questions: Vec<OpenQuestion>,
    pub stuck: Vec<ToRequeue>,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenQuestion {
    pub question: Name,
    pub belongs_to: Option<BelongsTo>,
    pub asked_by: Option<Name>,
    pub units_waiting: u32,
    pub options: Vec<Choice>,
    pub command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BelongsTo {
    pub goal: Name,
    pub issue: Name,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub key: String,
    pub label: FreeText,
    pub changes: FreeText,
    pub default: bool,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToRequeue {
    pub unit: Name,
    pub why: FreeText,
    pub command: String,
}

pub(crate) fn answer_command(factory: &str, reference: &str) -> String {
    format!("{factory} tracker answer {reference}")
}

pub(crate) fn with_those_that_filed_it(
    conn: &Connection,
    unit: UnitId,
) -> Result<Vec<UnitId>, tracker::Error> {
    let mut nearest_first = Vec::new();
    let mut next = Some(unit);
    while let Some(unit) = next.filter(|unit| !nearest_first.contains(unit)) {
        nearest_first.push(unit);
        next = tracker::parent_of(conn, unit)?.map(|parent| parent.unit.id);
    }
    Ok(nearest_first)
}

pub(crate) fn worked_by(goals: &Goals, unit: UnitId) -> Option<(&Goal, &GoalIssue)> {
    goals
        .goals
        .iter()
        .flat_map(|goal| goal.issues.iter().map(move |issue| (goal, issue)))
        .find(|(_, issue)| issue.units.iter().any(|work| work.unit == unit))
}

pub(crate) fn served_by<'g>(
    conn: &Connection,
    goals: &'g Goals,
    unit: UnitId,
) -> Result<Option<(&'g Goal, &'g GoalIssue)>, tracker::Error> {
    Ok(with_those_that_filed_it(conn, unit)?
        .into_iter()
        .find_map(|unit| worked_by(goals, unit)))
}

pub(crate) struct Asking<'a> {
    pub conn: &'a Connection,
    pub factory: &'a str,
    pub chosen_from: &'static str,
    pub goals: &'a Goals,
    pub names: &'a Names<'a>,
}

impl Asking<'_> {
    pub(crate) fn read(&self, questions: &[Question]) -> Result<NeedsTheOwner, tracker::Error> {
        let graph = WaitGraph::read(self.conn)?;
        Ok(NeedsTheOwner {
            unrecorded_replies: 0,
            questions: questions
                .iter()
                .filter(|question| question.resolution.is_none())
                .map(|question| self.open(question, &graph))
                .collect::<Result<_, _>>()?,
            stuck: tracker::stuck_units(self.conn)?
                .iter()
                .map(|stuck| self.to_requeue(stuck))
                .collect(),
        })
    }

    fn open(&self, question: &Question, graph: &WaitGraph) -> Result<OpenQuestion, tracker::Error> {
        let asked_by = question.asked_by.map(|asked| asked.unit);
        let answer = answer_command(self.factory, &question.reference().to_string());
        Ok(OpenQuestion {
            question: self.names.question(question),
            belongs_to: match asked_by {
                Some(unit) => self.belongs_to(unit)?,
                None => None,
            },
            asked_by: asked_by.map(|unit| self.names.unit(unit, "")),
            units_waiting: graph.count_above(Blocker::Question(question.id)),
            command: question
                .options
                .is_empty()
                .then(|| format!("{answer} --note \"\"")),
            options: question
                .options
                .iter()
                .map(|option| self.choice(option, question.default.as_deref(), &answer))
                .collect(),
        })
    }

    fn belongs_to(&self, unit: UnitId) -> Result<Option<BelongsTo>, tracker::Error> {
        let found = served_by(self.conn, self.goals, unit)?;
        Ok(found.map(|(goal, issue)| BelongsTo {
            goal: self
                .names
                .name(goal.title.as_ref().map(FreeText::as_str), goal.reference()),
            issue: self.names.name(
                issue.title.as_ref().map(FreeText::as_str),
                issue_id(issue.number),
            ),
        }))
    }

    fn choice(&self, option: &QuestionOption, default: Option<&str>, answer: &str) -> Choice {
        Choice {
            key: option.key.clone(),
            label: self.names.prose(&option.label),
            changes: self.names.prose(&option.changes),
            default: default == Some(option.key.as_str()),
            command: format!(
                "{answer} {} --note \"Chosen from {}\"",
                option.key, self.chosen_from
            ),
        }
    }

    fn to_requeue(&self, stuck: &StuckUnit) -> ToRequeue {
        ToRequeue {
            unit: self.names.unit(stuck.unit, &stuck.title),
            why: self.names.prose(&stuck.why),
            command: format!("{} tracker requeue {}", self.factory, stuck.unit),
        }
    }
}

pub(crate) fn counted(count: usize, one: &str) -> Option<String> {
    match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        more => Some(format!("{more} {one}s")),
    }
}

impl Choice {
    fn lines(&self) -> [String; 2] {
        let default = if self.default { " (the default)" } else { "" };
        [
            format!("  - {}{default}: {}", self.label, self.changes),
            format!("    {}", self.command),
        ]
    }
}

impl OpenQuestion {
    fn lines(&self) -> Vec<String> {
        let mut lines = vec![String::new(), format!("- {}", self.question)];
        match (&self.belongs_to, &self.asked_by) {
            (Some(BelongsTo { goal, issue }), _) => {
                lines.push(format!("  Goal: {goal}"));
                lines.push(format!("  Issue: {issue}"));
            }
            (None, Some(unit)) => lines.push(format!("  Belongs to no goal: {unit} asked it")),
            (None, None) => lines.push(String::from("  Belongs to no goal: no unit asked it")),
        }
        lines.push(match self.units_waiting {
            0 => String::from("  No unit waits on it"),
            1 => String::from("  1 unit waits on it"),
            more => format!("  {more} units wait on it"),
        });
        lines.extend(self.options.iter().flat_map(Choice::lines));
        if let Some(command) = &self.command {
            lines.push(String::from("  Write your answer between the quotes:"));
            lines.push(format!("    {command}"));
        }
        lines
    }
}

impl ToRequeue {
    fn lines(&self) -> [String; 3] {
        [
            String::new(),
            format!("- {}: stuck. {}", self.unit, self.why.brief()),
            format!("    {}", self.command),
        ]
    }
}

impl NeedsTheOwner {
    pub(crate) fn heading(&self) -> String {
        let counts: Vec<String> = [
            counted(self.questions.len(), "open question"),
            counted(self.stuck.len(), "stuck unit"),
        ]
        .into_iter()
        .flatten()
        .collect();
        if counts.is_empty() {
            return NOTHING.to_owned();
        }
        format!("Needs the operator: {}", counts.join(" and "))
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        match self.unrecorded_replies {
            0 => {}
            1 => lines.push(String::from(
                "1 unrecorded reply to the digest. Run goals replies",
            )),
            n => lines.push(format!(
                "{n} unrecorded replies to the digest. Run goals replies"
            )),
        }
        if lines.is_empty() || !self.questions.is_empty() || !self.stuck.is_empty() {
            lines.push(self.heading());
        }
        lines.extend(self.questions.iter().flat_map(OpenQuestion::lines));
        lines.extend(self.stuck.iter().flat_map(ToRequeue::lines));
        lines
    }
}
