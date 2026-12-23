use std::collections::BTreeMap;

use logdb::Reader;
use tracker::{Error, NewQuestion};
use wf::report::Step;
use wf::{Hand, Value, json};

pub fn ask_owner(hand: &mut Hand<'_>) -> Result<(), String> {
    let reader = Reader::open(&wf::log_path(hand.state_dir()), None)
        .map_err(|error| format!("cannot open the session log: {error}"))?;
    let now = hand.now();
    let mut tracker = hand.tracker();
    for (step, task) in [(Step::Session, "work"), (Step::Review, "review")] {
        let reports = reader
            .query(&format!(
                "SELECT json_extract(fields, '$.provider'), json_extract(fields, '$.worker'),
                        json_extract(fields, '$.reported_model')
                 FROM event WHERE name = '{}' AND json_type(fields, '$.reported_model') = 'text'
                 ORDER BY at DESC, id DESC",
                step.ended_event()
            ))
            .map_err(|error| format!("cannot read the models reported for {task}: {error}"))?;

        for ((provider, worker), models) in by_worker(&reports) {
            let latest = models[0];
            let Some(sessions) = models.iter().position(|&model| model != latest) else {
                continue;
            };
            let earlier = models[sessions];
            let noun = if sessions == 1 { "session" } else { "sessions" };
            let name = question_name(provider, worker, latest);
            let question = NewQuestion {
                name: Some(&name),
                title: &format!("The harness has not been re-examined for {latest}"),
                detail: &format!(
                    "Worker {worker} ({provider}) switched from {earlier} to {latest} for {task}. It has run {sessions} {noun} on {latest} since then. A harness reset answers this question."
                ),
                ..NewQuestion::default()
            };
            match tracker.add_question(&question, now) {
                Ok(_) | Err(Error::QuestionExists(_)) => {}
                Err(error) => {
                    return Err(format!("cannot ask about {worker} on {latest}: {error}"));
                }
            }
        }
    }
    Ok(())
}

fn by_worker(reports: &logdb::Table) -> BTreeMap<(&str, &str), Vec<&str>> {
    let mut models = BTreeMap::new();
    for row in &reports.rows {
        if let [
            Value::String(provider),
            Value::String(worker),
            Value::String(model),
        ] = row.as_slice()
            && !model.trim().is_empty()
        {
            models
                .entry((provider.as_str(), worker.as_str()))
                .or_insert_with(Vec::new)
                .push(model.as_str());
        }
    }
    models
}

fn question_name(provider: &str, worker: &str, model: &str) -> String {
    let words = format!("{provider}-{worker}-{model}")
        .to_ascii_lowercase()
        .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let digest = crate::arm::sha256(&json!([provider, worker, model]).to_string());
    format!("model-{words}-{}", &digest[..12])
}
