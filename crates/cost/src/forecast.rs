use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Context;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use lane::{Plan, WindowName};
use serde::{Deserialize, Serialize};
use strum::IntoEnumIterator;

use crate::units::LOG;

const USAGE_READ: &str = "usage.read";
const RATE_OVER: SignedDuration = SignedDuration::from_hours(24);
const SHORTEST_SPAN: SignedDuration = SignedDuration::from_hours(1);
const LEAST_MOVEMENT: u32 = 2;
const READING_IS_OFF_BY: u32 = 1;
const SAME_RESET_WITHIN: SignedDuration = SignedDuration::from_mins(5);
const FULL: u32 = 100;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Forecast {
    pub windows: Vec<WindowForecast>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WindowForecast {
    pub provider: Plan,
    pub window: WindowName,
    pub used_percent: u32,
    pub read_at: Timestamp,
    pub resets_at: Timestamp,
    pub points_per_hour: Option<f64>,
    #[serde(flatten)]
    pub outlook: Outlook,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "outlook", rename_all = "snake_case")]
pub enum Outlook {
    TooLittleData,
    UsedUp,
    Lasts {
        earliest: Option<Timestamp>,
    },
    RunsOut {
        runs_out_at: Timestamp,
        earliest: Timestamp,
        latest: Option<Timestamp>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reading {
    used_percent: u32,
    resets_at: Timestamp,
    read_at: Timestamp,
}

#[derive(Deserialize)]
struct Logged {
    provider: Plan,
    window: WindowName,
    used_percent: u32,
    resets_at: Timestamp,
    read_at: Timestamp,
    replaced_used_percent: Option<u32>,
    replaced_resets_at: Option<Timestamp>,
    replaced_read_at: Option<Timestamp>,
}

impl Logged {
    fn readings(&self) -> impl Iterator<Item = Reading> {
        let replaced = self
            .replaced_used_percent
            .zip(self.replaced_resets_at)
            .zip(self.replaced_read_at)
            .map(|((used_percent, resets_at), read_at)| Reading {
                used_percent,
                resets_at,
                read_at,
            });
        let kept = Reading {
            used_percent: self.used_percent,
            resets_at: self.resets_at,
            read_at: self.read_at,
        };
        replaced.into_iter().chain([kept])
    }
}

type Readings = BTreeMap<(Plan, WindowName), Vec<Reading>>;

fn logged(state_dir: &Path) -> anyhow::Result<Readings> {
    let log = state_dir.join(LOG);
    let rows = logdb::Reader::open(&log, None)
        .and_then(|reader| {
            reader.events(&logdb::Filter {
                name: Some(USAGE_READ.to_owned()),
                limit: u32::MAX,
                ..logdb::Filter::default()
            })
        })
        .with_context(|| format!("cannot read the log at {}", log.display()))?;
    let mut readings = Readings::new();
    for row in rows {
        if let Ok(logged) = serde_json::from_value::<Logged>(row.fields) {
            readings
                .entry((logged.provider, logged.window))
                .or_default()
                .extend(logged.readings());
        }
    }
    Ok(readings)
}

fn add_newest_kept(readings: &mut Readings, usage_file: &Path) {
    for plan in Plan::iter() {
        let usage = lane::read_usage(&plan.file(usage_file));
        for (window, kept) in [
            (WindowName::FiveHour, usage.five_hour),
            (WindowName::SevenDay, usage.seven_day),
        ] {
            if let Some(kept) = kept {
                readings.entry((plan, window)).or_default().push(Reading {
                    used_percent: kept.window.used_percent,
                    resets_at: kept.window.resets_at,
                    read_at: kept.read_at,
                });
            }
        }
    }
}

pub fn forecast(
    state_dir: &Path,
    usage_file: Option<&Path>,
    now: Timestamp,
) -> anyhow::Result<Forecast> {
    let mut readings = logged(state_dir)?;
    if let Some(usage_file) = usage_file {
        add_newest_kept(&mut readings, usage_file);
    }
    Ok(Forecast {
        windows: readings
            .into_iter()
            .filter_map(|((provider, window), mut readings)| {
                readings.retain(|reading| reading.read_at <= now);
                readings.sort_by_key(|reading| (reading.read_at, reading.used_percent));
                of_window(provider, window, readings, now)
            })
            .collect(),
    })
}

fn of_window(
    provider: Plan,
    window: WindowName,
    mut readings: Vec<Reading>,
    now: Timestamp,
) -> Option<WindowForecast> {
    let newest = *readings.last()?;
    let has_reset = newest.resets_at <= now;
    readings.retain(|reading| {
        reading.resets_at.duration_since(newest.resets_at).abs() <= SAME_RESET_WITHIN
    });
    let pace =
        Pace::between(oldest_of_the_last_day(&readings, newest), newest).filter(|_| !has_reset);
    Some(WindowForecast {
        provider,
        window,
        used_percent: if has_reset { 0 } else { newest.used_percent },
        read_at: newest.read_at,
        resets_at: newest.resets_at,
        points_per_hour: pace.map(Pace::points_per_hour),
        outlook: match pace {
            _ if !has_reset && newest.used_percent >= FULL => Outlook::UsedUp,
            Some(pace) => pace.outlook(),
            None => Outlook::TooLittleData,
        },
    })
}

fn oldest_of_the_last_day(readings: &[Reading], newest: Reading) -> Reading {
    let day_began = newest
        .read_at
        .checked_sub(RATE_OVER)
        .unwrap_or(Timestamp::MIN);
    let (before, within) =
        readings.split_at(readings.partition_point(|reading| reading.read_at < day_began));
    let first = within.first().copied().unwrap_or(newest);
    match before.last() {
        Some(last) if last.used_percent == first.used_percent => Reading {
            read_at: day_began,
            ..first
        },
        _ => first,
    }
}

#[derive(Debug, Clone, Copy)]
struct Pace {
    first: Reading,
    last: Reading,
    span: SignedDuration,
    points: u32,
}

impl Pace {
    fn between(first: Reading, last: Reading) -> Option<Pace> {
        let span = last.read_at.duration_since(first.read_at);
        let points = last.used_percent.saturating_sub(first.used_percent);
        (span >= SHORTEST_SPAN && points >= LEAST_MOVEMENT).then_some(Pace {
            first,
            last,
            span,
            points,
        })
    }

    fn points_per_hour(self) -> f64 {
        f64::from(self.points) / self.span.as_secs_f64() * 3600.0
    }

    fn runs_out_before_reset(self, first: u32, last: u32) -> Option<Timestamp> {
        let moved = last.checked_sub(first).filter(|moved| *moved > 0)?;
        let left = FULL.saturating_sub(last);
        let lasts_for = self.span.as_millis() * i128::from(left) / i128::from(moved);
        let lasts_for = SignedDuration::from_millis(i64::try_from(lasts_for).ok()?);
        self.last
            .read_at
            .checked_add(lasts_for)
            .ok()
            .filter(|at| *at < self.last.resets_at)
    }

    fn outlook(self) -> Outlook {
        let (first, last) = (self.first.used_percent, self.last.used_percent);
        let earliest = self.runs_out_before_reset(
            first.saturating_sub(READING_IS_OFF_BY),
            (last + READING_IS_OFF_BY).min(FULL),
        );
        let latest =
            self.runs_out_before_reset(first + READING_IS_OFF_BY, last - READING_IS_OFF_BY);
        match self.runs_out_before_reset(first, last) {
            Some(runs_out_at) => Outlook::RunsOut {
                runs_out_at,
                earliest: earliest.unwrap_or(runs_out_at),
                latest,
            },
            None => Outlook::Lasts { earliest },
        }
    }
}

fn local(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%a %-d %b %H:%M")
        .to_string()
}

impl Outlook {
    fn human(self) -> String {
        match self {
            Outlook::TooLittleData => String::from("too little data"),
            Outlook::UsedUp => String::from("used up until its reset"),
            Outlook::Lasts { earliest: None } => String::from("lasts to its reset"),
            Outlook::Lasts {
                earliest: Some(earliest),
            } => format!(
                "lasts to its reset, or runs out {} at the earliest",
                local(earliest)
            ),
            Outlook::RunsOut {
                runs_out_at,
                earliest,
                latest,
            } => format!(
                "runs out {}, {} at the earliest, {}",
                local(runs_out_at),
                local(earliest),
                match latest {
                    Some(latest) => format!("{} at the latest", local(latest)),
                    None => String::from("or lasts to its reset"),
                }
            ),
        }
    }
}

impl Forecast {
    pub fn human(&self) -> String {
        if self.windows.is_empty() {
            return String::from("no plan's usage has been read yet");
        }
        let header = [
            "PLAN",
            "WINDOW",
            "USED",
            "POINTS AN HOUR",
            "READ",
            "RESETS",
            "FORECAST",
        ];
        let mut rows = vec![header.map(String::from).to_vec()];
        rows.extend(self.windows.iter().map(|window| {
            vec![
                window.provider.name().to_owned(),
                window.window.to_string(),
                format!("{}%", window.used_percent),
                window
                    .points_per_hour
                    .map_or_else(|| String::from("unknown"), |rate| format!("{rate:.2}")),
                local(window.read_at),
                local(window.resets_at),
                window.outlook.human(),
            ]
        }));
        wf::table(&rows)
    }
}
