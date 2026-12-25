use std::path::{Path, PathBuf};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use lane::{LimitHit, Outage, PauseLevel, Usage, WindowName};
use serde::Serialize;
use store::Store;
use tracker::HeldByLevel;

use crate::output::Render;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Levels {
    pub plan: lane::Plan,
    pub usage_file: PathBuf,
    pub pause_below: u32,
}

impl Levels {
    pub fn held(&self, store: &Store, now: Timestamp) -> anyhow::Result<HeldByLevel> {
        let held = self
            .plan
            .held_by_level(store, &self.usage_file, self.pause_below, now)?;
        Ok(match held.any_has_its_own() {
            true => held,
            false => HeldByLevel::default(),
        })
    }
}

#[derive(Debug, Serialize)]
pub struct WindowLine {
    pub window: WindowName,
    pub used_percent: u32,
    pub resets_at: Timestamp,
    pub read_at: Timestamp,
    pub refused: bool,
}

#[derive(Debug, Serialize)]
pub struct PausedLine {
    pub until: Timestamp,
    pub why: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_try: Option<Timestamp>,
}

#[derive(Debug, Serialize)]
pub struct UsageShown {
    pub provider: Option<lane::Plan>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub other_plans: Vec<UsageShown>,
    pub file: PathBuf,
    pub windows: Vec<WindowLine>,
    pub limit_hit: Option<LimitHit>,
    pub outage: Option<Outage>,
    pub pause_below: u32,
    pub pause_below_from: String,
    pub paused: Option<PausedLine>,
}

pub fn shown(
    provider: Option<lane::Plan>,
    file: &Path,
    level: PauseLevel,
    now: Timestamp,
) -> UsageShown {
    let usage = provider
        .map(|_| lane::read_usage(file).trusted(now))
        .unwrap_or_default();
    let windows = [
        (WindowName::FiveHour, usage.five_hour),
        (WindowName::SevenDay, usage.seven_day),
    ]
    .into_iter()
    .filter_map(|(window, reading)| {
        let reading = reading?;
        Some(WindowLine {
            window,
            used_percent: usage.used(window, now)?,
            resets_at: reading.window.resets_at,
            read_at: reading.read_at,
            refused: reading.window.refused && reading.window.resets_at > now,
        })
    })
    .collect();
    let paused = Usage::pause(&usage, now, level.clone()).map(|pause| PausedLine {
        until: pause.until,
        why: pause.why,
        next_try: pause.next_try,
    });
    UsageShown {
        provider,
        other_plans: Vec::new(),
        file: file.to_path_buf(),
        windows,
        limit_hit: usage.limit_hit,
        outage: usage.outage,
        pause_below: level.percent,
        pause_below_from: level.from,
        paused,
    }
}

pub(crate) fn next_try(from: &str) -> String {
    format!("one lane tries a session from {from}, in case the limit was lifted early")
}

fn local(at: Timestamp, format: &str) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime(format)
        .to_string()
}

impl Render for UsageShown {
    fn human(&self) -> String {
        let Some(provider) = self.provider else {
            return "No configured worker reports plan usage.\n".into();
        };
        let mut text = format!("{}\n", provider.name());
        if self.windows.is_empty() {
            text.push_str("usage: not known yet, no session on this machine has reported it\n");
        }
        for line in &self.windows {
            let refused = if line.refused {
                ", sessions refused"
            } else {
                ""
            };
            text.push_str(&format!(
                "{}: {}% used{refused}, resets {} (read {})\n",
                line.window,
                line.used_percent,
                local(line.resets_at, "%a %H:%M"),
                local(line.read_at, "%a %H:%M"),
            ));
        }
        if let Some(hit) = &self.limit_hit {
            text.push_str(&format!(
                "last session ended by the limit: {} ({})\n",
                local(hit.at, "%a %H:%M"),
                hit.why
            ));
        }
        if let Some(refused) = self.outage.as_ref().and_then(|out| out.sign_in.as_ref()) {
            text.push_str(&format!("{refused}: {}\n", provider.how_to_sign_in()));
        }
        if let Some(outage) = &self.outage {
            text.push_str(&format!(
                "last session the provider could not serve: {}, {} in a row, waited out until {} ({})\n",
                local(outage.at, "%a %H:%M"),
                outage.in_a_row,
                local(outage.until, "%a %H:%M"),
                outage.why
            ));
        }
        match &self.paused {
            Some(paused) => {
                text.push_str(&format!(
                    "lanes are paused until {}: {}\n",
                    local(paused.until, "%a %H:%M"),
                    paused.why
                ));
                if let Some(next) = paused.next_try {
                    text.push_str(&format!("{}\n", next_try(&local(next, "%a %H:%M"))));
                }
            }
            None => text.push_str("lanes are not paused for usage\n"),
        }
        text.push_str(&format!(
            "lanes pause below {}% of the 5-hour window left: {}\n",
            self.pause_below, self.pause_below_from
        ));
        for plan in &self.other_plans {
            text.push_str(&plan.human());
        }
        text
    }
}
