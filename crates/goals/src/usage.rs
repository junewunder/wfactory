use std::collections::BTreeMap;
use std::path::Path;

use cost::Usage;
use rusqlite::Connection;

use crate::grouped::{Goal, Goals};
use crate::owner_needs::served_by;

pub(crate) struct UsageOfGoals {
    by_url: Result<BTreeMap<String, Usage>, String>,
}

impl UsageOfGoals {
    pub(crate) fn read(
        state_dir: &Path,
        conn: &Connection,
        goals: &Goals,
    ) -> Result<UsageOfGoals, tracker::Error> {
        let units = match cost::units(state_dir, None) {
            Ok(units) => units,
            Err(error) => {
                return Ok(UsageOfGoals {
                    by_url: Err(format!("{error:#}")),
                });
            }
        };
        let mut by_url: BTreeMap<String, Usage> = BTreeMap::new();
        for unit in units.each() {
            if let Some((goal, _)) = served_by(conn, goals, unit.unit)? {
                *by_url.entry(goal.url.clone()).or_default() += unit.figures.total;
            }
        }
        Ok(UsageOfGoals { by_url: Ok(by_url) })
    }

    pub(crate) fn of(&self, goal: &Goal) -> Option<Usage> {
        self.by_url
            .as_ref()
            .ok()?
            .get(&goal.url)
            .copied()
            .filter(|usage| usage.sessions > 0)
    }

    pub(crate) fn why_unknown(&self) -> Option<&str> {
        self.by_url.as_ref().err().map(String::as_str)
    }
}

pub(crate) fn words(usage: &Usage) -> String {
    let tokens = [
        usage.input_tokens,
        usage.cached_input_tokens,
        usage.output_tokens,
    ];
    let used = if tokens.iter().all(Option::is_none) {
        String::from("unknown")
    } else {
        let [input, cached, output] = tokens.map(|tokens| usage.in_words(tokens));
        format!("{input} in, {cached} cached, {output} out")
    };
    let reported = usage.sessions.saturating_sub(usage.usage_unknown);
    let sessions = match usage.sessions {
        1 => "session",
        _ => "sessions",
    };
    format!(
        "Tokens used: {used} ({reported} of {} {sessions} reported)",
        usage.sessions
    )
}
