use anyhow::ensure;
use jiff::{SignedDuration, Timestamp};
use lane::{StepTaken, WhichAttempt};
use serde::Serialize;
use tracker::{Tracker, UnitId};

use crate::commands::{Call, open_store, table};
use crate::output::Render;

pub(super) fn steps(id: UnitId, which: WhichAttempt, call: Call<'_>) -> anyhow::Result<()> {
    let mut store = open_store(call.state_dir, call.now)?;
    let unit = Tracker::new(&mut store).show(id)?.0;
    if let WhichAttempt::Number(attempt) = which {
        ensure!(unit.attempt > 0, "unit {id} was never claimed");
        ensure!(
            (1..=unit.attempt).contains(&attempt),
            "unit {id} has no attempt {attempt}: its last is attempt {}",
            unit.attempt
        );
    }
    let snapshot = store.sql()?.unchecked_transaction()?;
    let steps = lane::steps_taken(&snapshot, id, which, call.factory.scopes, call.now)?;
    drop(snapshot);
    call.out.show(&Steps {
        unit: id,
        title: unit.title,
        steps,
    })
}

#[derive(Debug, Serialize)]
struct Steps {
    unit: UnitId,
    title: String,
    steps: Vec<StepTaken>,
}

fn in_words(ms: i64) -> String {
    format!("{:#}", SignedDuration::from_secs(ms / 1000))
}

fn to_the_second(at: Timestamp) -> String {
    format!("{at:.0}")
}

fn waited(step: &StepTaken) -> String {
    if step.waited.is_empty() {
        return String::from("-");
    }
    step.waited
        .iter()
        .map(|waited| {
            format!(
                "{} for {}",
                in_words(waited.ms),
                waited.waited_for.in_words()
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl Render for Steps {
    fn human(&self) -> String {
        let named = format!("{} (unit {})", self.title, self.unit);
        if self.steps.is_empty() {
            return format!("{named} took no step");
        }
        self.steps
            .chunk_by(|one, next| one.attempt == next.attempt)
            .filter_map(|steps| Some((steps.first()?.attempt, steps)))
            .map(|(attempt, steps)| {
                let mut rows =
                    vec![["STEP", "NAME", "START", "TOOK", "WAITED", "ENDED"].map(String::from)];
                rows.extend(steps.iter().map(|step| {
                    [
                        step.step
                            .map_or_else(|| String::from("-"), |step| step.to_string()),
                        step.name.clone(),
                        to_the_second(step.started_at),
                        in_words(step.ms),
                        waited(step),
                        step.ending(),
                    ]
                }));
                format!("{named}, attempt {attempt}\n\n{}", table(&rows))
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}
