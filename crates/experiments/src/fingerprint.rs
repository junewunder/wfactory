use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{Arms, Record};

pub(crate) fn of_design(record: &Record) -> String {
    let Record {
        question,
        baseline,
        change,
        friction,
        cases,
        session_budget,
        stop_rule,
        arms,
        id: _,
        name: _,
        former_names: _,
        status: _,
        goal: _,
        outcome: _,
        learned: _,
        uncertain: _,
        next: _,
        trial_counts: _,
        sessions_used: _,
        usage: _,
        too_easy: _,
        design_fingerprint: _,
        earlier_closings: _,
        parent: _,
    } = record;
    let arms = arms.as_ref().map(|arms| {
        let Arms {
            baseline,
            changed,
            repeats,
            compare_whole_arms,
            compare_cost_and_time,
            max_cases_flipped_to_fail,
        } = arms;
        let mut design = vec![
            json!(baseline),
            json!(changed),
            json!(repeats),
            json!(compare_whole_arms),
            json!(max_cases_flipped_to_fail),
        ];
        design.extend(compare_cost_and_time.then(|| json!("compare_cost_and_time")));
        design
    });
    let design = json!([
        question,
        baseline,
        change,
        friction,
        cases,
        session_budget,
        stop_rule,
        arms
    ]);
    Sha256::digest(design.to_string())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
