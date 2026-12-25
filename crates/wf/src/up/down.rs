use jiff::Timestamp;
use lane::{AtDown, UnitAtDown, age_in_words};
use serde::Serialize;
use tracker::Run;

use super::sign_ins::local_time;
use crate::output::Render;

#[derive(Debug, Serialize)]
pub struct DownLine {
    pub run: Run,
    pub now: bool,
    pub dry_run: bool,
    pub in_flight: Vec<UnitAtDown>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_flight_unread: Option<String>,
    #[serde(skip)]
    pub at: Timestamp,
}

impl Render for DownLine {
    fn human(&self) -> String {
        let run = &self.run;
        let ends = run.grace_ends().filter(|ends| *ends > self.at);
        let does = match (ends, run.until) {
            (Some(ends), Some(until)) => format!(
                "lanes stop claiming; sessions still running and units still waiting get {:#} to finish, counted from {}, so until {}",
                run.grace,
                local_time(until),
                local_time(ends)
            ),
            _ => String::from(
                "stopping now; sessions still running are stopped without counting their attempt",
            ),
        };
        let mut text = if self.dry_run {
            format!(
                "nothing changed. down would do this to run {}: {does}",
                run.id
            )
        } else {
            format!("run {}: {does}", run.id)
        };
        for unit in &self.in_flight {
            text.push_str(&format!(
                "\n  unit {} {:?} (attempt {}, {}): {}",
                unit.unit,
                unit.title,
                unit.attempt,
                unit.state,
                becomes(unit, self.at)
            ));
        }
        if let Some(why) = &self.in_flight_unread {
            text.push_str(&format!(
                "\nwarning: the run is stopping, but the units in flight could not be listed: {why}"
            ));
        }
        text
    }
}

fn becomes(unit: &UnitAtDown, now: Timestamp) -> String {
    let has_run = |since: Timestamp| {
        format!(
            "its session has run {}",
            age_in_words(now.duration_since(since))
        )
    };
    match &unit.at_down {
        AtDown::SessionStops {
            session_since,
            stops_at,
        } if *stops_at <= now => format!("{} and is stopped now", has_run(*session_since)),
        AtDown::SessionStops {
            session_since,
            stops_at,
        } => format!(
            "{} and is stopped at {} unless it ends before",
            has_run(*session_since),
            local_time(*stops_at)
        ),
        AtDown::SessionIsStopping { session_since } => format!(
            "{} and has already been told to stop",
            has_run(*session_since)
        ),
        AtDown::WorkStops { stops_at } if *stops_at <= now => {
            String::from("no session of it is running, and its other work is stopped now")
        }
        AtDown::WorkStops { stops_at } => format!(
            "no session of it is running, and its lane works on until {} at the latest",
            local_time(*stops_at)
        ),
        AtDown::NotOfTheRun => format!(
            "goes on, since {} holds it and no lane of the run",
            unit.holder.as_deref().unwrap_or("someone else")
        ),
        AtDown::LandsUntil { until } => format!(
            "its landing goes on, and is left for the next run if it is not through by {}",
            local_time(*until)
        ),
        AtDown::LandingLeft { lander_down: None } => {
            String::from("its landing is left for the next run")
        }
        AtDown::LandingLeft {
            lander_down: Some(why),
        } => format!("its landing is left for the next run, as its lander is down: {why}"),
        AtDown::WaitsUntil { until, on } => format!(
            "goes on if its wait ends by {}, and is left waiting otherwise{}",
            local_time(*until),
            waits_on(on)
        ),
        AtDown::LeftWaiting { on } => format!("is left waiting{}", waits_on(on)),
    }
}

pub(super) fn waits_on(on: &[String]) -> String {
    if on.is_empty() {
        String::new()
    } else {
        format!("; it waits on {}", on.join(" and "))
    }
}
