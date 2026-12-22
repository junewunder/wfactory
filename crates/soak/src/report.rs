use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;

const DONE: &str = "done";
const LEFT_TO_THE_OWNER: [&str; 3] = ["dropped", "parked", "stuck"];

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Unit {
    pub id: i64,
    pub title: String,
    pub state: String,
    pub attempt: u32,
}

impl Unit {
    pub fn is_done(&self) -> bool {
        self.state == DONE
    }

    pub fn runs_no_further(&self) -> bool {
        self.is_done() || LEFT_TO_THE_OWNER.contains(&self.state.as_str())
    }
}

#[derive(Debug, Deserialize)]
struct Because {
    unit: i64,
    why: String,
}

#[derive(Debug, Deserialize)]
struct WaitsOn {
    unit: i64,
    on: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct NeedsTheOwner {
    stuck: Vec<Because>,
}

#[derive(Debug, Deserialize)]
struct Waits {
    needs: Vec<WaitsOn>,
    waiting: Vec<WaitsOn>,
    room: Vec<Because>,
    #[serde(default)]
    builds: Vec<Because>,
}

#[derive(Debug, Deserialize)]
pub struct Status {
    pub run: Option<serde::de::IgnoredAny>,
    needs_the_owner: NeedsTheOwner,
    waits: Waits,
}

impl Status {
    fn reasons(self) -> BTreeMap<i64, Vec<String>> {
        let because = self
            .needs_the_owner
            .stuck
            .into_iter()
            .chain(self.waits.room)
            .chain(self.waits.builds)
            .map(|line| (line.unit, line.why));
        let waits = self
            .waits
            .needs
            .into_iter()
            .chain(self.waits.waiting)
            .filter(|line| !line.on.is_empty())
            .map(|line| (line.unit, format!("waits on {}", line.on.join(", "))));
        let mut reasons: BTreeMap<i64, Vec<String>> = BTreeMap::new();
        for (unit, why) in because.chain(waits) {
            if !why.trim().is_empty() {
                reasons.entry(unit).or_default().push(why);
            }
        }
        reasons
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Drained,
    TimeUp,
}

#[derive(Debug)]
struct Line {
    unit: Unit,
    reason: Option<String>,
}

#[derive(Debug)]
pub struct Report {
    ended: Ended,
    lines: Vec<Line>,
    breaches: Vec<String>,
}

impl Report {
    pub fn new(ended: Ended, units: Vec<Unit>, status: Status, breaches: Vec<String>) -> Report {
        let mut reasons = status.reasons();
        let mut lines: Vec<Line> = units
            .into_iter()
            .map(|unit| Line {
                reason: reasons
                    .remove(&unit.id)
                    .filter(|_| !unit.is_done())
                    .map(|reasons| reasons.join("; ")),
                unit,
            })
            .collect();
        lines.sort_by(|a, b| (&a.unit.title, a.unit.id).cmp(&(&b.unit.title, b.unit.id)));
        Report {
            ended,
            lines,
            breaches,
        }
    }

    pub fn passes(&self) -> bool {
        self.unexplained() == 0 && self.breaches.is_empty()
    }

    pub fn unexplained(&self) -> usize {
        self.lines
            .iter()
            .filter(|line| !line.unit.is_done() && line.reason.is_none())
            .count()
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let done = self.lines.iter().filter(|line| line.unit.is_done()).count();
        writeln!(
            f,
            "{done} of {} units done, {} neither done nor explained; {}",
            self.lines.len(),
            self.unexplained(),
            match self.ended {
                Ended::Drained => "the queue drained",
                Ended::TimeUp => "stopped when --for had passed",
            }
        )?;
        for Line { unit, reason } in &self.lines {
            write!(
                f,
                "  {} (unit {}): {}, attempts {}",
                unit.title, unit.id, unit.state, unit.attempt
            )?;
            match reason {
                Some(reason) => writeln!(f, ": {reason}")?,
                None if unit.is_done() => writeln!(f)?,
                None => writeln!(f, ": status gives no reason")?,
            }
        }
        if self.breaches.is_empty() {
            writeln!(
                f,
                "every unit had one holder at a time, every state change is in the log, and only checked work landed"
            )?;
        } else {
            writeln!(f, "{} breaches of what wf promises", self.breaches.len())?;
            for breach in &self.breaches {
                writeln!(f, "  {breach}")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn unit(id: i64, title: &str, state: &str, attempt: u32) -> Unit {
        Unit {
            id,
            title: title.to_owned(),
            state: state.to_owned(),
            attempt,
        }
    }

    fn status() -> Status {
        serde_json::from_value(json!({
            "run": null,
            "needs_the_owner": {"stuck": [{"unit": 4, "why": "no route to host"}]},
            "waits": {
                "needs": [{"unit": 2, "on": ["unit 4 (stuck)", "q:key (open)"]}],
                "waiting": [{"unit": 5, "on": []}],
                "room": [],
            },
        }))
        .unwrap()
    }

    #[test]
    fn units_are_listed_by_title_then_id_with_the_reason_status_gives() {
        let units = vec![
            unit(5, "Write b", "waiting", 1),
            unit(4, "Write b", "stuck", 3),
            unit(2, "Write c", "queued", 0),
            unit(9, "Write a", "done", 2),
        ];
        let report = Report::new(Ended::TimeUp, units, status(), Vec::new());
        assert_eq!(
            report.to_string(),
            "1 of 4 units done, 1 neither done nor explained; stopped when --for had passed\n  \
             Write a (unit 9): done, attempts 2\n  \
             Write b (unit 4): stuck, attempts 3: no route to host\n  \
             Write b (unit 5): waiting, attempts 1: status gives no reason\n  \
             Write c (unit 2): queued, attempts 0: waits on unit 4 (stuck), q:key (open)\n\
             every unit had one holder at a time, every state change is in the log, and only checked work landed\n"
        );
        assert_eq!(report.unexplained(), 1);
        assert!(!report.passes());
    }

    #[test]
    fn a_breach_fails_a_run_whose_units_are_all_done_and_is_printed() {
        let ended = |breaches| {
            let units = vec![unit(9, "Write a", "done", 2)];
            Report::new(Ended::Drained, units, status(), breaches)
        };
        assert!(ended(Vec::new()).passes());
        let broken = ended(vec![String::from("Write a (unit 9) had two holders")]);
        assert!(!broken.passes());
        assert_eq!(
            broken.to_string(),
            "1 of 1 units done, 0 neither done nor explained; the queue drained\n  \
             Write a (unit 9): done, attempts 2\n\
             1 breaches of what wf promises\n  \
             Write a (unit 9) had two holders\n"
        );
    }

    #[test]
    fn a_status_that_no_longer_says_what_units_wait_on_is_refused() {
        let renamed = json!({"run": null, "needs_the_owner": {"stuck": []}, "waits": {}});
        assert!(serde_json::from_value::<Status>(renamed).is_err());
    }
}
