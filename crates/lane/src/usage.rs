use std::fmt::{self, Display};
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::Error;

pub const USAGE_FILE: &str = "wf/usage.json";
pub const USAGE_FILE_ENV: &str = "WF_USAGE_FILE";
pub const DEFAULT_PAUSE_BELOW: u32 = 8;
pub const USAGE_RECHECK: SignedDuration = SignedDuration::from_mins(1);
pub const LIMIT_WAIT: SignedDuration = SignedDuration::from_mins(30);
pub const READING_AHEAD: SignedDuration = SignedDuration::from_mins(5);
pub const USAGE_LIMIT_ENDED: &str = "the plan's usage limit ended its session";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowName {
    FiveHour,
    SevenDay,
}

impl WindowName {
    pub fn of(stream_name: &str) -> Option<WindowName> {
        match stream_name {
            "five_hour" => Some(WindowName::FiveHour),
            "seven_day" => Some(WindowName::SevenDay),
            _ => None,
        }
    }
}

impl Display for WindowName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            WindowName::FiveHour => "5-hour window",
            WindowName::SevenDay => "week",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub used_percent: u32,
    pub resets_at: Timestamp,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RateLimits {
    pub five_hour: Option<Window>,
    pub seven_day: Option<Window>,
}

impl RateLimits {
    pub fn is_empty(&self) -> bool {
        self.five_hour.is_none() && self.seven_day.is_none()
    }

    pub fn set(&mut self, name: WindowName, window: Window) {
        match name {
            WindowName::FiveHour => self.five_hour = Some(window),
            WindowName::SevenDay => self.seven_day = Some(window),
        }
    }

    pub fn update(&mut self, newer: RateLimits) {
        self.five_hour = newer.five_hour.or(self.five_hour);
        self.seven_day = newer.seven_day.or(self.seven_day);
    }

    pub fn refused(&self) -> Option<WindowName> {
        [
            (WindowName::FiveHour, self.five_hour),
            (WindowName::SevenDay, self.seven_day),
        ]
        .into_iter()
        .find_map(|(name, window)| window.filter(|window| window.refused).map(|_| name))
    }
}

pub fn used_percent(utilization: f64) -> Option<u32> {
    if !utilization.is_finite() || utilization < 0.0 {
        return None;
    }
    let millionths = (utilization * 1_000_000.0).round();
    let percent = (millionths / 10_000.0).ceil();
    Some(percent.min(f64::from(u32::MAX)) as u32)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    #[serde(flatten)]
    pub window: Window,
    pub read_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitHit {
    pub at: Timestamp,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub five_hour: Option<Reading>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seven_day: Option<Reading>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_hit: Option<LimitHit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pause {
    pub until: Timestamp,
    pub why: String,
}

impl Display for Pause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} until {}", self.why, self.until)
    }
}

impl Usage {
    fn readings(&self) -> [(WindowName, Option<&Reading>); 2] {
        [
            (WindowName::FiveHour, self.five_hour.as_ref()),
            (WindowName::SevenDay, self.seven_day.as_ref()),
        ]
    }

    fn slot(&mut self, name: WindowName) -> &mut Option<Reading> {
        match name {
            WindowName::FiveHour => &mut self.five_hour,
            WindowName::SevenDay => &mut self.seven_day,
        }
    }

    pub fn take(&mut self, limits: &RateLimits, read_at: Timestamp, now: Timestamp) -> bool {
        let mut changed = false;
        for (name, window) in [
            (WindowName::FiveHour, limits.five_hour),
            (WindowName::SevenDay, limits.seven_day),
        ] {
            let Some(window) = window else {
                continue;
            };
            let slot = self.slot(name);
            if slot.is_none_or(|kept| kept.read_at <= read_at || ahead_of(kept.read_at, now)) {
                *slot = Some(Reading { window, read_at });
                changed = true;
            }
        }
        changed
    }

    pub fn trusted(&self, now: Timestamp) -> Usage {
        let ahead = |at: Timestamp| ahead_of(at, now);
        Usage {
            five_hour: self.five_hour.filter(|reading| !ahead(reading.read_at)),
            seven_day: self.seven_day.filter(|reading| !ahead(reading.read_at)),
            limit_hit: self.limit_hit.clone().filter(|hit| !ahead(hit.at)),
        }
    }

    pub fn used(&self, name: WindowName, now: Timestamp) -> Option<u32> {
        let reading = match name {
            WindowName::FiveHour => self.five_hour,
            WindowName::SevenDay => self.seven_day,
        }?;
        Some(match reading.window.resets_at <= now {
            true => 0,
            false => reading.window.used_percent,
        })
    }

    pub fn pause(&self, now: Timestamp, pause_below: u32) -> Option<Pause> {
        let usage = self.trusted(now);
        let mut pauses = Vec::new();
        for (name, reading) in usage.readings() {
            let Some(reading) = reading.filter(|reading| reading.window.resets_at > now) else {
                continue;
            };
            if reading.window.refused {
                pauses.push(Pause {
                    until: reading.window.resets_at,
                    why: format!("the plan refused sessions for the {name}"),
                });
            }
        }
        if let Some(reading) = usage
            .five_hour
            .filter(|reading| reading.window.resets_at > now)
        {
            let left = 100u32.saturating_sub(reading.window.used_percent);
            if left < pause_below {
                pauses.push(Pause {
                    until: reading.window.resets_at,
                    why: format!(
                        "{left}% of the 5-hour window is left, under the {pause_below}% the lanes keep"
                    ),
                });
            }
        }
        if let Some(hit) = &usage.limit_hit {
            let read_since = usage
                .readings()
                .into_iter()
                .any(|(_, reading)| reading.is_some_and(|reading| reading.read_at > hit.at));
            let until = hit.at.saturating_add(LIMIT_WAIT).unwrap_or(hit.at);
            if !read_since && until > now {
                pauses.push(Pause {
                    until,
                    why: format!(
                        "{USAGE_LIMIT_ENDED} ({}) and no reading since says when it resets",
                        hit.why
                    ),
                });
            }
        }
        pauses.into_iter().max_by_key(|pause| pause.until)
    }
}

fn ahead_of(at: Timestamp, now: Timestamp) -> bool {
    at > now.saturating_add(READING_AHEAD).unwrap_or(now)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Plan {
    Claude,
    Codex,
}

impl Plan {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }

    pub fn file(self, base: &Path) -> PathBuf {
        match self {
            Self::Claude => base.to_owned(),
            Self::Codex => {
                let mut path = base.as_os_str().to_owned();
                path.push(".codex");
                path.into()
            }
        }
    }

    pub(crate) fn pause(self, settings: &crate::Settings, now: Timestamp) -> Option<Pause> {
        let file = self.file(settings.usage_file.as_ref()?);
        let mut pause = read_usage(&file).pause(now, settings.pause_below)?;
        pause.why = format!("{}: {}", self.name(), pause.why);
        Some(pause)
    }
}

pub fn usage_file() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(USAGE_FILE_ENV)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Some(path);
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .map(|home| home.join(".local").join("state").join(USAGE_FILE))
}

pub fn read_usage(path: &Path) -> Usage {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(name: "usage.unreadable", path = %path.display(), why = %error, "usage.unreadable");
            }
            return Usage::default();
        }
    };
    serde_json::from_str(&text).unwrap_or_else(|error| {
        tracing::warn!(name: "usage.unreadable", path = %path.display(), why = %error, "usage.unreadable");
        Usage::default()
    })
}

fn write_usage(path: &Path, usage: &Usage) -> Result<(), Error> {
    let io = |what: &'static str, path: &Path| {
        let path = path.to_path_buf();
        move |source| Error::Io { what, path, source }
    };
    let text = serde_json::to_string(usage)?;
    let partial = path.with_extension(format!("{}.partial", std::process::id()));
    std::fs::write(&partial, format!("{text}\n")).map_err(io("write", &partial))?;
    std::fs::rename(&partial, path).map_err(io("rename", &partial))?;
    Ok(())
}

fn change_usage(path: &Path, change: impl FnOnce(&mut Usage) -> bool) -> Result<(), Error> {
    let io = |what: &'static str, path: &Path| {
        let path = path.to_path_buf();
        move |source| Error::Io { what, path, source }
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io("create", dir))?;
    }
    let lock_path = path.with_extension("lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(io("open", &lock_path))?;
    lock.lock().map_err(io("lock", &lock_path))?;
    let mut usage = read_usage(path);
    if change(&mut usage) {
        write_usage(path, &usage)?;
    }
    Ok(())
}

pub fn take_reading(
    path: &Path,
    limits: &RateLimits,
    read_at: Timestamp,
    now: Timestamp,
) -> Result<(), Error> {
    if limits.is_empty() {
        return Ok(());
    }
    change_usage(path, |usage| {
        let changed = usage.take(limits, read_at, now);
        if changed {
            tracing::debug!(
                name: "usage.read",
                five_hour = usage.five_hour.map(|reading| reading.window.used_percent),
                seven_day = usage.seven_day.map(|reading| reading.window.used_percent),
                "usage.read"
            );
        }
        changed
    })
}

pub fn take_limit_hit(path: &Path, why: &str, at: Timestamp, now: Timestamp) -> Result<(), Error> {
    change_usage(path, |usage| {
        if usage
            .limit_hit
            .as_ref()
            .is_some_and(|hit| hit.at >= at && !ahead_of(hit.at, now))
        {
            return false;
        }
        usage.limit_hit = Some(LimitHit {
            at,
            why: why.to_owned(),
        });
        true
    })
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};

    use super::{LIMIT_WAIT, LimitHit, RateLimits, Reading, Usage, Window, used_percent};

    fn at(minutes: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + minutes * 60).unwrap()
    }

    fn window(used_percent: u32, resets_at: Timestamp) -> Window {
        Window {
            used_percent,
            resets_at,
            refused: false,
        }
    }

    #[test]
    fn a_share_is_rounded_up_so_92_and_a_half_used_is_under_8_left() {
        assert_eq!(used_percent(0.925), Some(93));
        assert_eq!(used_percent(0.07), Some(7));
        assert_eq!(used_percent(0.92), Some(92));
        assert_eq!(used_percent(f64::NAN), None);
    }

    #[test]
    fn under_the_share_left_pauses_until_the_reset_and_a_passed_reset_is_fresh() {
        let mut usage = Usage::default();
        let limits = RateLimits {
            five_hour: Some(window(93, at(60))),
            seven_day: Some(window(99, at(600))),
        };
        usage.take(&limits, at(0), at(0));
        let pause = usage.pause(at(1), 8).unwrap();
        assert_eq!(pause.until, at(60));
        assert!(pause.why.contains("7% of the 5-hour window"), "{pause}");
        assert_eq!(usage.pause(at(1), 7), None, "the week never pauses");
        assert_eq!(usage.pause(at(60), 8), None);
        assert_eq!(usage.used(super::WindowName::FiveHour, at(60)), Some(0));
    }

    #[test]
    fn each_window_keeps_its_newest_reading() {
        let mut usage = Usage::default();
        usage.take(
            &RateLimits {
                five_hour: Some(window(50, at(60))),
                seven_day: Some(window(10, at(600))),
            },
            at(5),
            at(5),
        );
        usage.take(
            &RateLimits {
                five_hour: None,
                seven_day: Some(window(11, at(600))),
            },
            at(6),
            at(6),
        );
        assert!(!usage.take(
            &RateLimits {
                five_hour: Some(window(95, at(60))),
                seven_day: None,
            },
            at(4),
            at(6),
        ));
        assert_eq!(usage.five_hour.unwrap().window.used_percent, 50);
        assert_eq!(usage.seven_day.unwrap().window.used_percent, 11);
    }

    #[test]
    fn a_refused_window_pauses_until_it_resets_even_the_week() {
        let usage = Usage {
            seven_day: Some(Reading {
                window: Window {
                    refused: true,
                    ..window(100, at(600))
                },
                read_at: at(0),
            }),
            ..Usage::default()
        };
        assert_eq!(usage.pause(at(1), 8).unwrap().until, at(600));
    }

    #[test]
    fn a_limit_hit_with_no_reading_since_pauses_for_the_limit_wait() {
        let mut usage = Usage {
            limit_hit: Some(LimitHit {
                at: at(10),
                why: String::from("You've hit your limit"),
            }),
            ..Usage::default()
        };
        assert_eq!(usage.pause(at(11), 8).unwrap().until, at(10) + LIMIT_WAIT);
        assert_eq!(usage.pause(at(10) + LIMIT_WAIT, 8), None);
        usage.take(
            &RateLimits {
                five_hour: Some(window(20, at(60))),
                seven_day: None,
            },
            at(12),
            at(12),
        );
        assert_eq!(
            usage.pause(at(13), 8),
            None,
            "a reading since says it is fine"
        );
    }

    #[test]
    fn a_reading_dated_well_ahead_of_now_is_as_none() {
        let mut usage = Usage::default();
        usage.take(
            &RateLimits {
                five_hour: Some(window(99, at(600))),
                seven_day: None,
            },
            at(0) + SignedDuration::from_hours(2),
            at(0) + SignedDuration::from_hours(2),
        );
        assert_eq!(usage.pause(at(0), 8), None);
        assert!(
            usage.take(
                &RateLimits {
                    five_hour: Some(window(97, at(600))),
                    seven_day: None,
                },
                at(1),
                at(1),
            ),
            "a reading dated well ahead does not block a real one"
        );
        assert_eq!(usage.pause(at(2), 8).unwrap().until, at(600));
    }

    #[test]
    fn a_reading_written_late_does_not_replace_a_newer_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wf").join("usage.json");
        let seven_day = |used| RateLimits {
            five_hour: None,
            seven_day: Some(window(used, at(6000))),
        };
        super::take_reading(&path, &seven_day(17), at(7), at(8)).unwrap();
        super::take_reading(&path, &seven_day(11), at(1), at(8)).unwrap();
        assert_eq!(
            super::read_usage(&path)
                .seven_day
                .unwrap()
                .window
                .used_percent,
            17
        );
    }

    #[test]
    fn a_limit_hit_written_late_does_not_replace_a_newer_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wf").join("usage.json");
        super::take_limit_hit(&path, "newer", at(7), at(8)).unwrap();
        super::take_limit_hit(&path, "older", at(1), at(8)).unwrap();
        assert_eq!(super::read_usage(&path).limit_hit.unwrap().why, "newer");
    }

    #[test]
    fn writers_on_one_file_each_keep_their_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wf").join("usage.json");
        std::thread::scope(|scope| {
            for n in 0..8u32 {
                let path = &path;
                scope.spawn(move || {
                    let limits = match n % 2 {
                        0 => RateLimits {
                            five_hour: Some(window(50 + n, at(600))),
                            seven_day: None,
                        },
                        _ => RateLimits {
                            five_hour: None,
                            seven_day: Some(window(10 + n, at(6000))),
                        },
                    };
                    super::take_reading(path, &limits, at(i64::from(n)), at(8)).unwrap();
                });
            }
        });
        let kept = super::read_usage(&path);
        assert_eq!(kept.five_hour.unwrap().window.used_percent, 56);
        assert_eq!(kept.seven_day.unwrap().window.used_percent, 17);
    }
}
