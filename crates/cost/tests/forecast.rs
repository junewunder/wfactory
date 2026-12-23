#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use cost::{Outlook, WindowForecast, forecast};
use jiff::{SignedDuration, Timestamp};
use lane::{Plan, RateLimits, Window, WindowName};
use support::{Factory, at};

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;

struct Read {
    second: i64,
    used_percent: u32,
    resets: i64,
}

fn week(used_percent: u32, resets: i64) -> RateLimits {
    RateLimits {
        five_hour: None,
        seven_day: Some(Window {
            used_percent,
            resets_at: at(resets),
            refused: false,
        }),
    }
}

fn takes(factory: &Factory, readings: &[Read]) {
    let file = factory.dir.path().join("usage.json");
    factory.logging(|| {
        for read in readings {
            let read_at = at(read.second);
            let limits = week(read.used_percent, read.resets);
            lane::take_reading(Plan::Claude, &file, &limits, read_at, read_at).unwrap();
        }
    });
}

fn the_week(factory: &Factory, now: i64) -> WindowForecast {
    let file = factory.dir.path().join("usage.json");
    let mut shown = forecast(factory.dir.path(), Some(&file), at(now)).unwrap();
    assert_eq!(shown.windows.len(), 1, "{shown:?}");
    let week = shown.windows.remove(0);
    assert_eq!(
        (week.provider, week.window),
        (Plan::Claude, WindowName::SevenDay)
    );
    week
}

fn forecast_of(readings: &[(i64, u32)], resets: i64) -> WindowForecast {
    let factory = Factory::new();
    let readings: Vec<Read> = readings
        .iter()
        .map(|(second, used_percent)| Read {
            second: *second,
            used_percent: *used_percent,
            resets,
        })
        .collect();
    takes(&factory, &readings);
    the_week(&factory, readings.last().unwrap().second)
}

fn days_after(at_second: i64, days: f64) -> Timestamp {
    at(at_second) + SignedDuration::from_secs_f64(days * 86_400.0)
}

fn assert_near(what: &str, found: Timestamp, expected: Timestamp) {
    assert!(
        found.duration_since(expected).abs() < SignedDuration::from_secs(2),
        "{what}: {found}, not {expected}"
    );
}

#[test]
fn a_week_that_went_from_10_to_40_percent_in_a_day_runs_out_in_two_days() {
    let week = forecast_of(&[(DAY, 10), (DAY + 12 * HOUR, 22), (2 * DAY, 40)], 7 * DAY);
    assert_eq!(week.used_percent, 40);
    assert_eq!(week.points_per_hour, Some(1.25));
    let Outlook::RunsOut {
        runs_out_at,
        earliest,
        latest,
    } = week.outlook
    else {
        panic!("{week:?}");
    };
    assert_near("runs out", runs_out_at, days_after(2 * DAY, 2.0));
    assert_near("earliest", earliest, days_after(2 * DAY, 59.0 / 32.0));
    assert_near("latest", latest.unwrap(), days_after(2 * DAY, 61.0 / 28.0));
}

#[test]
fn a_week_mostly_used_on_its_first_day_lasts_at_the_two_points_a_day_it_moves_since() {
    let mut readings = vec![(0, 0), (DAY, 60)];
    readings.extend((1..=6).map(|half_days| {
        (
            DAY + half_days * DAY / 2,
            60 + u32::try_from(half_days).unwrap(),
        )
    }));
    let week = forecast_of(&readings, 7 * DAY);
    assert_eq!(week.used_percent, 66);
    assert_eq!(
        week.outlook,
        Outlook::Lasts { earliest: None },
        "Take the rate from the last 24 hours of readings, not from the share used since the window began"
    );
}

#[test]
fn readings_from_before_the_last_reset_are_not_used() {
    let factory = Factory::new();
    let read = |second, used_percent, resets| Read {
        second,
        used_percent,
        resets,
    };
    takes(
        &factory,
        &[
            read(0, 1, 12 * HOUR),
            read(11 * HOUR, 5, 12 * HOUR),
            read(13 * HOUR, 10, 7 * DAY),
            read(13 * HOUR + 1800, 12, 7 * DAY),
        ],
    );
    let too_soon = the_week(&factory, 14 * HOUR);
    assert_eq!(too_soon.outlook, Outlook::TooLittleData);
    takes(&factory, &[read(15 * HOUR, 14, 7 * DAY)]);
    assert_eq!(the_week(&factory, 15 * HOUR).points_per_hour, Some(2.0));
    let reset_since = the_week(&factory, 7 * DAY);
    assert_eq!(
        (reset_since.used_percent, reset_since.outlook),
        (0, Outlook::TooLittleData)
    );
}

#[test]
fn an_idle_stretch_counts_though_its_repeated_readings_are_not_logged() {
    let hourly = |hours: std::ops::RangeInclusive<i64>, used: u32| {
        hours.map(move |hour| (hour * HOUR, used))
    };
    let then_worked: Vec<_> = hourly(0..=38, 40)
        .chain([(39 * HOUR, 46), (40 * HOUR, 52)])
        .collect();
    assert_eq!(
        forecast_of(&then_worked, 7 * DAY).points_per_hour,
        Some(0.5),
        "it stood at 40% when the 24 hours began"
    );
    let then_idle: Vec<_> = [(0, 40), (2 * HOUR, 52)]
        .into_iter()
        .chain(hourly(3..=24, 52))
        .collect();
    assert_eq!(
        forecast_of(&then_idle, 7 * DAY).points_per_hour,
        Some(0.5),
        "it still stood at 52% at the newest reading"
    );
}

#[test]
fn under_an_hour_or_under_two_points_is_too_little_data() {
    let outlook = |readings: &[(i64, u32)]| {
        let week = forecast_of(readings, 7 * DAY);
        assert_eq!(
            week.points_per_hour.is_none(),
            week.outlook == Outlook::TooLittleData
        );
        week.outlook
    };
    assert_eq!(outlook(&[(0, 10)]), Outlook::TooLittleData);
    assert_eq!(outlook(&[(0, 10), (HOUR - 1, 30)]), Outlook::TooLittleData);
    assert_eq!(outlook(&[(0, 10), (DAY, 11)]), Outlook::TooLittleData);
    assert!(matches!(
        outlook(&[(0, 10), (HOUR, 12)]),
        Outlook::RunsOut { latest: None, .. }
    ));
}

#[test]
fn a_window_that_may_go_either_way_says_so_in_words_and_as_json() {
    let factory = Factory::new();
    let read = |second, used_percent| Read {
        second,
        used_percent,
        resets: 7 * DAY,
    };
    takes(&factory, &[read(2 * DAY, 48), read(3 * DAY, 60)]);
    let file = factory.dir.path().join("usage.json");
    let shown = forecast(factory.dir.path(), Some(&file), at(3 * DAY)).unwrap();
    let human = shown.human();
    assert!(
        human.contains("60%")
            && human.contains("runs out ")
            && human.contains("or lasts to its reset"),
        "{human}"
    );
    let json = serde_json::to_value(&shown).unwrap();
    let week = &json["windows"][0];
    assert_eq!(week["provider"], "claude");
    assert_eq!(week["window"], "seven_day");
    assert_eq!(week["outlook"], "runs_out");
    assert_eq!(week["points_per_hour"], 0.5);
    assert!(week["earliest"].is_string(), "{week}");
    assert!(week["latest"].is_null(), "{week}");

    let factory = Factory::new();
    takes(&factory, &[read(2 * DAY, 51), read(3 * DAY, 60)]);
    let shown = forecast(factory.dir.path(), None, at(3 * DAY)).unwrap();
    assert!(
        shown.human().contains("lasts to its reset, or runs out "),
        "{}",
        shown.human()
    );
    let json = serde_json::to_value(&shown).unwrap();
    assert_eq!(json["windows"][0]["outlook"], "lasts");
    assert!(json["windows"][0]["earliest"].is_string(), "{json}");
}

#[test]
fn a_full_window_is_used_up_and_one_never_read_is_not_listed() {
    assert_eq!(forecast_of(&[(0, 100)], 7 * DAY).outlook, Outlook::UsedUp);
    let factory = Factory::new();
    let shown = forecast(factory.dir.path(), None, at(0)).unwrap();
    assert_eq!(shown.windows, []);
    assert_eq!(shown.human(), "no plan's usage has been read yet");
}
