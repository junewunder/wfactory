use experiments::{Comparison, Id, PlannedTrial, Trial, Trials};
use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value, json};

#[derive(Args)]
#[command(
    about = "List an experiment's trials in the order to run them, marking those that have a record",
    long_about = "List an experiment's trials in the order to run them, marking those that have a record. The baseline arm runs first: every case once, then every repeat. Then the changed arm runs on the cases that leave it room to do better. A case the baseline arm passed every time is set aside, and its trials under the changed arm are marked as not to run. When the experiment names a friction, such a case still has room if the baseline arm made calls that match it, and with compare_cost_and_time = true under [arms] in the record every case has. Once the baseline arm has run every case, and with those set aside too few are left to show a difference, the plan says how many are left and nothing more is to run. The experiment's id decides the order, so it is the same every time. A trial is marked when a record names its case, its repeat and its arm, with the arm's fingerprint in brackets: an arm changed under the same name may have more than one."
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
        let comparison = record.compare(&trials).ok();
        let sets_aside = |planned: &PlannedTrial| {
            comparison
                .as_ref()
                .is_some_and(|it| it.sets_aside(planned.side, &planned.case))
        };
        let too_easy = comparison.as_ref().and_then(Comparison::too_easy);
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
        lines.extend(marked.iter().zip(1..).map(|((planned, recorded), place)| {
            let mut line = line(place, planned, recorded);
            if recorded.is_empty() && sets_aside(planned) {
                line.push_str("  not to run: ");
                line.push_str(match too_easy {
                    Some(_) => "too few cases are left to show a difference",
                    None => "the baseline arm passed this case every time",
                });
            }
            line
        }));
        lines.extend(too_easy.map(|it| it.to_string()));
        let json = marked
            .iter()
            .map(|(planned, recorded)| {
                let mut shown = as_json(planned, recorded)?;
                if recorded.is_empty() && sets_aside(planned) {
                    shown["set_aside"] = json!(true);
                }
                Ok(shown)
            })
            .collect::<Result<Vec<Value>>>()?;
        let mut shown = json!({ "title": record.title(), "seed": seed, "trials": json });
        if let Some(too_easy) = too_easy {
            shown["too_easy"] = json!(too_easy);
        }
        hand.show(&lines.join("\n"), &shown)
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
