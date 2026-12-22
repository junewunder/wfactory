use experiments::{Id, PlannedTrial, Trial, Trials};
use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value, json};

#[derive(Args)]
#[command(
    about = "List an experiment's trials in the order to run them, marking those that have a record",
    long_about = "List an experiment's trials in the order to run them, marking those that have a record. Each case runs under both arms, one right after the other, and every case runs once before any is repeated. The experiment's id decides the order, so it is the same every time. A trial is marked when a record names its case, its repeat and its arm, with the arm's fingerprint in brackets: an arm changed under the same name may have more than one."
)]
pub struct Plan {
    #[arg(help = "The experiment's id, such as E-001")]
    id: Id,
}

impl Plan {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let record = super::records(hand)?.read(self.id)?;
        let seed = self.id.seed();
        let plan = record.plan(seed)?;
        let trials = Trials::of_state_dir(hand.state_dir()).of_experiment(self.id)?;
        let marked: Vec<(&PlannedTrial, Vec<&Trial>)> = plan
            .iter()
            .map(|planned| {
                let recorded = trials
                    .iter()
                    .filter(|trial| planned.is_recorded_by(trial))
                    .collect();
                (planned, recorded)
            })
            .collect();
        let done = marked
            .iter()
            .filter(|(_, recorded)| !recorded.is_empty())
            .count();
        let mut lines = vec![format!(
            "{}  {} trials, {done} with a record",
            record.title(),
            plan.len()
        )];
        lines.extend(
            marked
                .iter()
                .zip(1..)
                .map(|((planned, recorded), place)| line(place, planned, recorded)),
        );
        let json = marked
            .iter()
            .map(|(planned, recorded)| as_json(planned, recorded))
            .collect::<Result<Vec<Value>>>()?;
        hand.show(
            &lines.join("\n"),
            &json!({ "title": record.title(), "seed": seed, "trials": json }),
        )
    }
}

fn line(place: usize, planned: &PlannedTrial, recorded: &[&Trial]) -> String {
    let mut line = format!(
        "{place}. {}, repeat {}, {} arm {}",
        planned.case, planned.repeat, planned.side, planned.arm
    );
    if !recorded.is_empty() {
        let verdicts: Vec<String> = recorded
            .iter()
            .map(|trial| format!("{} [{}]", trial.verdict, trial.arm.fingerprint))
            .collect();
        line.push_str("  recorded: ");
        line.push_str(&verdicts.join("; "));
    }
    line
}

fn as_json(planned: &PlannedTrial, recorded: &[&Trial]) -> Result<Value> {
    let mut shown = serde_json::to_value(planned)?;
    shown["recorded"] = recorded
        .iter()
        .map(|trial| json!({ "fingerprint": trial.arm.fingerprint, "verdict": trial.verdict }))
        .collect();
    Ok(shown)
}
