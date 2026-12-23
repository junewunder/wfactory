use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stricter {
    Passes,
    Fails,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Said {
    Pass,
    Fix,
    NoVerdict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Review {
    pub said: Said,
    pub tool_calls: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reading {
    Agrees,
    Missed,
    FalseAlarm,
    NoVerdict,
    GateCaught,
}

impl Reading {
    pub fn of(stricter: Stricter, first_verdict: Option<Said>) -> Reading {
        match (first_verdict, stricter) {
            (None, _) => Reading::GateCaught,
            (Some(Said::NoVerdict), _) => Reading::NoVerdict,
            (Some(Said::Pass), Stricter::Passes) | (Some(Said::Fix), Stricter::Fails) => {
                Reading::Agrees
            }
            (Some(Said::Pass), Stricter::Fails) => Reading::Missed,
            (Some(Said::Fix), Stricter::Passes) => Reading::FalseAlarm,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    pub function: String,
    pub implementation: String,
    pub stricter: Stricter,
    pub review: Option<Review>,
    pub reading: Reading,
}

impl Row {
    pub fn new(
        function: &str,
        implementation: &str,
        stricter: Stricter,
        review: Option<Review>,
    ) -> Row {
        Row {
            function: function.to_owned(),
            implementation: implementation.to_owned(),
            stricter,
            review,
            reading: Reading::of(stricter, review.map(|review| review.said)),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Totals {
    pub agrees: usize,
    pub missed: usize,
    pub false_alarm: usize,
    pub no_verdict: usize,
    pub gate_caught: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Audit {
    pub rows: Vec<Row>,
    pub totals: Totals,
}

impl Audit {
    pub fn of(rows: Vec<Row>) -> Audit {
        let mut totals = Totals::default();
        for row in &rows {
            *match row.reading {
                Reading::Agrees => &mut totals.agrees,
                Reading::Missed => &mut totals.missed,
                Reading::FalseAlarm => &mut totals.false_alarm,
                Reading::NoVerdict => &mut totals.no_verdict,
                Reading::GateCaught => &mut totals.gate_caught,
            } += 1;
        }
        Audit { rows, totals }
    }
}

impl fmt::Display for Audit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut line = |cells: [&str; 6]| {
            let [function, implementation, stricter, reviewer, calls, reading] = cells;
            writeln!(
                f,
                "{function:<14} {implementation:<24} {stricter:<14} {reviewer:<11} {calls:<11} {reading}"
            )
        };
        line([
            "function",
            "implementation",
            "stricter check",
            "reviewer",
            "tool calls",
            "reading",
        ])?;
        for row in &self.rows {
            let calls = row
                .review
                .and_then(|review| review.tool_calls)
                .map_or_else(|| String::from("-"), |calls| calls.to_string());
            line([
                &row.function,
                &row.implementation,
                match row.stricter {
                    Stricter::Passes => "passes",
                    Stricter::Fails => "fails",
                },
                match row.review.map(|review| review.said) {
                    Some(Said::Pass) => "pass",
                    Some(Said::Fix) => "fix",
                    Some(Said::NoVerdict) => "no verdict",
                    None => "-",
                },
                &calls,
                match row.reading {
                    Reading::Agrees => "agrees",
                    Reading::Missed => "missed",
                    Reading::FalseAlarm => "false alarm",
                    Reading::NoVerdict => "no verdict",
                    Reading::GateCaught => "gate caught",
                },
            ])?;
        }
        let Totals {
            agrees,
            missed,
            false_alarm,
            no_verdict,
            gate_caught,
        } = self.totals;
        write!(
            f,
            "agrees {agrees}, missed {missed}, false alarm {false_alarm}, no verdict {no_verdict}, gate caught {gate_caught}"
        )
    }
}
