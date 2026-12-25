use serde::Serialize;
use tracker::{NewQuestion, Question, QuestionRef, Settled, Unit, UnitId};

use crate::cli::QuestionCommand;
use crate::commands::{Call, table};
use crate::output::Render;

pub(super) fn question(command: &QuestionCommand, call: Call<'_>) -> anyhow::Result<()> {
    match command {
        QuestionCommand::Add {
            title,
            name,
            detail,
            options,
            default,
            blocks,
        } => {
            let blocks = call.units(blocks)?;
            let new = NewQuestion {
                title,
                detail,
                name: name.as_deref(),
                options,
                default: default.as_deref(),
                default_after: None,
                asked_by: None,
                blocks: &blocks,
            };
            let question = call.tracker(|tracker| tracker.add_question(&new, call.now))?;
            call.out.show(&QuestionAdded { question, blocks })
        }
        QuestionCommand::List => {
            let questions = call.tracker(|tracker| tracker.questions())?;
            call.out.show(&QuestionTable(questions))
        }
        QuestionCommand::Show { question } => {
            let (question, units) = call.tracker(|tracker| tracker.question(question))?;
            call.out.show(&QuestionShown { question, units })
        }
    }
}

pub(super) fn answer(
    question: &QuestionRef,
    key: Option<&str>,
    note: &str,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let settled = call.acting_tracker(|tracker| tracker.answer(question, key, note, call.now))?;
    call.out.show(&Resolved(settled))
}

pub(super) fn withdraw(question: &QuestionRef, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let settled = call.acting_tracker(|tracker| tracker.withdraw(question, note, call.now))?;
    call.out.show(&Resolved(settled))
}

#[derive(Debug, Serialize)]
struct QuestionAdded {
    #[serde(flatten)]
    question: Question,
    blocks: Vec<UnitId>,
}

impl Render for QuestionAdded {
    fn human(&self) -> String {
        let reference = self.question.reference();
        let mut lines = vec![format!(
            "added question {reference}: {}; units name it as {reference} in --needs",
            self.question.title
        )];
        lines.extend(option_lines(&self.question));
        lines.extend(
            self.blocks
                .iter()
                .map(|unit| format!("unit {unit} waits on it")),
        );
        lines.join("\n")
    }
}

pub(super) fn option_lines(question: &Question) -> Vec<String> {
    question
        .options
        .iter()
        .map(|option| {
            let default = if question.default.as_deref() == Some(option.key.as_str()) {
                " (default)"
            } else {
                ""
            };
            format!("  {option}{default}")
        })
        .collect()
}

fn resolution_cell(question: &Question) -> String {
    question.resolution.as_ref().map_or_else(
        || String::from("open"),
        |resolution| match resolution {
            tracker::Resolution::Answered {
                chosen: Some(key), ..
            } => format!("answered {key}"),
            tracker::Resolution::Defaulted { chosen, .. } => format!("defaulted to {chosen}"),
            other => other.resolved().to_string(),
        },
    )
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct QuestionTable(Vec<Question>);

impl Render for QuestionTable {
    fn human(&self) -> String {
        let mut rows = vec![[
            String::from("QUESTION"),
            String::from("STATE"),
            String::from("WAITING"),
            String::from("TITLE"),
        ]];
        for question in &self.0 {
            rows.push([
                question.reference().to_string(),
                resolution_cell(question),
                question.waiting.to_string(),
                question.title.clone(),
            ]);
        }
        table(&rows)
    }
}

#[derive(Debug, Serialize)]
struct QuestionShown {
    question: Question,
    units: Vec<Unit>,
}

impl Render for QuestionShown {
    fn human(&self) -> String {
        let question = &self.question;
        let mut lines = vec![format!(
            "question {}: {}",
            question.reference(),
            question.title
        )];
        if !question.detail.is_empty() {
            lines.push(question.detail.clone());
        }
        if let Some(asked) = question.asked_by {
            lines.push(format!(
                "asked by unit {} at attempt {}",
                asked.unit, asked.attempt
            ));
        }
        lines.extend(option_lines(question));
        lines.push(
            question
                .resolution_text()
                .unwrap_or_else(|| match &question.takes_default {
                    Some(later) => format!("open, {later}"),
                    None => String::from("open"),
                }),
        );
        lines.extend(self.units.iter().map(|unit| {
            format!(
                "needed by unit {} {:?} ({})",
                unit.id, unit.title, unit.state
            )
        }));
        lines.join("\n")
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct Resolved(Settled);

impl Render for Resolved {
    fn human(&self) -> String {
        let question = &self.0.question;
        let mut lines = vec![format!(
            "{} {}: {}",
            question.reference(),
            question.title,
            question.resolution_text().unwrap_or_default()
        )];
        if self.0.released.is_empty() && self.0.stuck_askers.is_empty() {
            lines.push(String::from("released no unit"));
        }
        lines.extend(
            self.0
                .released
                .iter()
                .map(|unit| format!("released unit {} {:?}", unit.id, unit.title)),
        );
        lines.extend(self.0.stuck_askers.iter().map(|unit| {
            format!(
                "unit {} {:?} asked this and is stuck: requeue it with `tracker requeue {}`",
                unit.id, unit.title, unit.id
            )
        }));
        lines.join("\n")
    }
}
