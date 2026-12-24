use crate::trial_run::room::in_seconds;
use experiments::{Arm, Id, Trial, TrialCounts, count_trials};
use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value, json};

#[derive(Args)]
#[command(
    about = "Count verdicts by arm and case, then list the experiment's recorded trials",
    long_about = "Count verdicts by arm and case, then list the trials in recording order. Each arm is its name and fingerprint together. Only passes and failures count toward the pass rate. Trials without a verdict are counted separately.\n\nWith --json, a null case marks an arm total. Each trial includes its full fingerprint, duration in milliseconds, ending and any further facts.\n\nWAITED is the time in which a job of the trial waited for a place in a slot or for memory on this machine, and WORKED is the rest from its start to its end. A trial recorded without the first is unknown there, and all its time counts as worked."
)]
pub struct Trials {
    #[arg(help = "The experiment's id, such as E-001")]
    id: Id,
}

impl Trials {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let _span = tracing::info_span!("experiment_trials", experiment = %self.id).entered();
        let title = super::records(hand)?.read(self.id)?.title();
        let trials = experiments::Trials::of_state_dir(hand.state_dir()).of_experiment(self.id)?;
        let summary = count_trials(&trials);
        let human = if trials.is_empty() {
            format!("{title}\nno trials recorded")
        } else {
            let width = fingerprint_width(&summary);
            let counts = summary_table(&summary, width);
            let details = trial_table(&trials, width);
            format!("{title}\n{counts}\n\n{details}")
        };
        let details = trials.iter().map(as_json).collect::<Result<Vec<_>>>()?;
        hand.show(
            &human,
            &json!({ "title": title, "summary": summary, "trials": details }),
        )
    }
}

fn fingerprint_width(summary: &[TrialCounts<'_>]) -> usize {
    let mut width = 12;
    for pair in summary.windows(2) {
        let (left, right) = (pair[0].arm, pair[1].arm);
        if left.name == right.name && left.fingerprint != right.fingerprint {
            let shared = left
                .fingerprint
                .chars()
                .zip(right.fingerprint.chars())
                .take_while(|(a, b)| a == b)
                .count();
            width = width.max(shared + 1);
        }
    }
    width
}

fn label(arm: &Arm, width: usize) -> String {
    format!("{} [{:.width$}]", arm.name, arm.fingerprint)
}

fn summary_table(summary: &[TrialCounts<'_>], width: usize) -> String {
    let mut rows = vec![["ARM", "CASE", "TRIALS", "VERDICTS"].map(String::from)];
    rows.extend(summary.iter().map(|row| {
        let passed = match row.judged() {
            0 => String::from("0 passed"),
            judged => format!("{} of {judged} passed", row.passes),
        };
        [
            label(row.arm, width),
            row.case.unwrap_or("total").to_owned(),
            row.trials.to_string(),
            format!(
                "{passed}, {} failed, {} no verdict",
                row.fails, row.no_verdict
            ),
        ]
        .map(one_line)
    }));
    wf::table(&rows)
}

fn trial_table(trials: &[Trial], width: usize) -> String {
    let mut rows = vec![
        [
            "CASE", "ARM", "REPEAT", "VERDICT", "SESSIONS", "WORKED", "WAITED", "EVIDENCE",
        ]
        .map(String::from),
    ];
    rows.extend(trials.iter().map(|trial| {
        let sessions = if trial.sessions.is_empty() {
            String::from("0")
        } else {
            format!("{} ({})", trial.sessions.len(), trial.sessions.join(", "))
        };
        [
            trial.case.clone(),
            label(&trial.arm, width),
            trial.repeat.to_string(),
            trial.verdict.to_string(),
            sessions,
            in_seconds(trial.worked()),
            trial
                .waited_for_room()
                .map_or_else(|| String::from("unknown"), in_seconds),
            trial.evidence.clone(),
        ]
        .map(one_line)
    }));
    wf::table(&rows)
}

fn one_line(text: String) -> String {
    text.replace(['\r', '\n'], " ")
}

fn as_json(trial: &Trial) -> Result<Value> {
    let mut shown = serde_json::to_value(trial)?;
    shown["duration_ms"] = json!(trial.ended.duration_since(trial.started).as_millis());
    shown["worked_ms"] = json!(trial.worked().as_millis());
    Ok(shown)
}
