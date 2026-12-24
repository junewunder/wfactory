use std::collections::BTreeMap;

use experiments::{Answer, ComparedCase, ComparedCost, Id, Reading, Trials};
use wf::anyhow::Result;
use wf::clap::{self, Args};
use wf::{Hand, Value, json};

#[derive(Args)]
#[command(
    about = "Compare an experiment's two arms case by case, setting noisy cases apart",
    long_about = "Compare an experiment's two arms case by case, from its trial records. Each case gets one of five answers: both pass, both fail, flipped to pass, flipped to fail or no verdict. An arm passes a case only when every repeat passed. A case with a trial missing or without a verdict is no verdict. A case the baseline arm both passed and failed is noisy: it is listed apart and counted nowhere. A case the baseline arm passed every time is too easy: no other arm can do better on it, so the changed arm is not run on it and it is listed apart as set aside. Clean cases are those that are neither noisy, too easy nor without a verdict. With too few of them the summary gives no direction. It says too easy to tell when the easy cases are why, and no difference only when the baseline arm had room to do better.\n\nWith compare_cost_and_time = true under [arms] in the record no case is too easy, and the tokens and the time each arm took are added up over the cases both passed.\n\nWhen the experiment's record names a friction, each case also shows, for each repeat under each arm, how many of the worker sessions' tool calls matched it and how many calls there were, as trial run counted them. The counts change no answer. A count that could not be told is unknown, which is not zero."
)]
pub struct Compare {
    #[arg(help = "The experiment's id, such as E-001")]
    id: Id,
}

impl Compare {
    pub fn run(&self, hand: &Hand<'_>) -> Result<()> {
        let record = super::records(hand)?.read(self.id)?;
        let trials = Trials::of_state_dir(hand.state_dir()).of_experiment(self.id)?;
        let comparison = record.compare(&trials)?;
        let root = hand.root()?;
        let titles = comparison
            .cases
            .iter()
            .map(|case| Ok((case.case.as_str(), cases::known_title(root, &case.case)?)))
            .collect::<Result<BTreeMap<&str, String>>>()?;
        let titled =
            |case: &ComparedCase| format!("{} ({})", titles[case.case.as_str()], case.case);

        let mut lines = vec![record.title()];
        for answer in Answer::all() {
            lines.push(format!("{answer}: {}", comparison.count(answer)));
            lines.extend(
                comparison
                    .read_as(Reading::Answered(answer))
                    .map(|case| line(&titled(case), case)),
            );
        }
        let noisy: Vec<&ComparedCase> = comparison.read_as(Reading::Noisy).collect();
        if !noisy.is_empty() {
            lines.push(String::from("noisy, counted nowhere:"));
            lines.extend(noisy.iter().map(|case| line(&titled(case), case)));
        }
        let set_aside: Vec<&ComparedCase> = comparison.read_as(Reading::SetAside).collect();
        if !set_aside.is_empty() {
            lines.push(String::from("too easy, set aside:"));
            lines.extend(set_aside.iter().map(|case| line(&titled(case), case)));
        }
        lines.extend(comparison.cost.iter().flat_map(ComparedCost::lines));
        let summary = comparison.summary();
        lines.push(summary.to_string());

        let answered: Vec<Value> = comparison
            .cases
            .iter()
            .filter_map(|case| match case.reading() {
                Reading::Answered(answer) => {
                    let mut shown = as_json(&titled(case), case);
                    shown["answer"] = json!(answer);
                    Some(shown)
                }
                Reading::Noisy | Reading::SetAside => None,
            })
            .collect();
        let apart = |cases: &[&ComparedCase]| -> Vec<Value> {
            cases
                .iter()
                .map(|case| as_json(&titled(case), case))
                .collect()
        };
        let mut shown = json!({
            "title": record.title(),
            "cases": answered,
            "counts": comparison.counts(),
            "noisy": apart(&noisy),
            "set_aside": apart(&set_aside),
            "summary": summary,
        });
        if let Some(cost) = comparison.cost {
            shown["cost"] = json!(cost);
        }
        hand.show(&lines.join("\n"), &shown)
    }
}

fn line(titled: &str, case: &ComparedCase) -> String {
    let mut lines = vec![format!(
        "  {titled}  baseline: {}  changed: {}",
        in_words(&case.baseline),
        in_words(&case.changed)
    )];
    lines.extend(case.friction.as_ref().map(|friction| {
        format!(
            "    calls matching {}  baseline: {}  changed: {}",
            friction.name,
            in_words(&friction.baseline),
            in_words(&friction.changed)
        )
    }));
    lines.join("\n")
}

fn in_words(of_each_repeat: &[Option<impl ToString>]) -> String {
    let words: Vec<String> = of_each_repeat
        .iter()
        .map(|it| {
            it.as_ref()
                .map_or_else(|| String::from("missing"), ToString::to_string)
        })
        .collect();
    words.join("; ")
}

fn as_json(titled: &str, case: &ComparedCase) -> Value {
    let mut shown = json!({
        "title": titled,
        "case": case.case,
        "baseline": case.baseline,
        "changed": case.changed,
    });
    if let Some(friction) = &case.friction {
        shown["friction"] = json!(friction);
    }
    shown
}
