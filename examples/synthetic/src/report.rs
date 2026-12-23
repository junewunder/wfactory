use std::fmt;
use std::time::Duration;

use wf::{SignedDuration, UnitId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    pub id: UnitId,
    pub title: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub landed: Vec<Unit>,
    pub stuck: Vec<Unit>,
    pub unfinished: Vec<Unit>,
    pub gate_runs: u32,
    pub base_merges: u32,
    pub lanes: u32,
    pub ran_for: Duration,
    pub red: Option<String>,
}

impl Report {
    fn landed_per_minute(&self) -> f64 {
        self.landed.len() as f64 * 60.0 / self.ran_for.as_secs_f64()
    }
}

fn whole_seconds(took: Duration) -> SignedDuration {
    SignedDuration::from_secs(i64::try_from(took.as_secs()).unwrap_or(i64::MAX))
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "{} landed", self.landed.len())?;
        for unit in &self.landed {
            writeln!(f, "  {} (unit {})", unit.title, unit.id)?;
        }
        writeln!(f, "{} stuck", self.stuck.len())?;
        for unit in &self.stuck {
            let why = unit.note.lines().next().unwrap_or_default();
            writeln!(f, "  {} (unit {}): {why}", unit.title, unit.id)?;
        }
        if !self.unfinished.is_empty() {
            writeln!(
                f,
                "{} not finished when the time ran out",
                self.unfinished.len()
            )?;
            for unit in &self.unfinished {
                writeln!(f, "  {} (unit {})", unit.title, unit.id)?;
            }
        }
        writeln!(f, "Gate runs          {}", self.gate_runs)?;
        writeln!(f, "Base merges        {}", self.base_merges)?;
        writeln!(
            f,
            "Landed per minute  {:.1} on {} lanes, which ran for {:#}",
            self.landed_per_minute(),
            self.lanes,
            whole_seconds(self.ran_for)
        )?;
        match &self.red {
            None => write!(f, "The default branch passes its check"),
            Some(said) => write!(f, "The default branch fails its check:\n{said}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(id: i64, title: &str, note: &str) -> Unit {
        Unit {
            id: UnitId(id),
            title: title.to_owned(),
            note: note.to_owned(),
        }
    }

    #[test]
    fn a_report_names_each_change_by_its_title_then_its_id_under_how_it_ended() {
        let report = Report {
            landed: vec![unit(1, "Add a page", ""), unit(3, "Raise a limit", "")],
            stuck: vec![unit(2, "Rename a term", "the base kept moving\nmore")],
            unfinished: vec![unit(4, "List a page", "")],
            gate_runs: 7,
            base_merges: 3,
            lanes: 2,
            ran_for: Duration::from_secs(90),
            red: Some(String::from("a term is undefined")),
        };
        assert_eq!(
            report.to_string(),
            "2 landed
  Add a page (unit 1)
  Raise a limit (unit 3)
1 stuck
  Rename a term (unit 2): the base kept moving
1 not finished when the time ran out
  List a page (unit 4)
Gate runs          7
Base merges        3
Landed per minute  1.3 on 2 lanes, which ran for 1m 30s
The default branch fails its check:
a term is undefined"
        );
    }
}
