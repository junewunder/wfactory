use std::collections::BTreeMap;
use std::path::Path;

use jobs::{FOUND_ROOM_EVENT, LEFT_WITHOUT_ROOM_EVENT, WAIT_HEARD_WITHIN, WAITS_FOR_ROOM_EVENT};
use wf::anyhow::Result;
use wf::{SignedDuration, Timestamp};

struct Heard {
    began: Timestamp,
    waited: SignedDuration,
    last: Timestamp,
    over: bool,
}

impl Heard {
    fn at(logged: Timestamp, waited: SignedDuration, over: bool) -> Heard {
        Heard {
            began: logged - waited,
            waited,
            last: logged,
            over,
        }
    }

    fn and(self, other: Heard) -> Heard {
        Heard {
            began: self.began.min(other.began),
            waited: self.waited.max(other.waited),
            last: self.last.max(other.last),
            over: self.over || other.over,
        }
    }

    fn span(&self, from: Timestamp, until: Timestamp) -> (Timestamp, Timestamp) {
        let still_waits = !self.over && until.duration_since(self.last) <= WAIT_HEARD_WITHIN;
        let ended = if still_waits {
            until
        } else {
            self.began + self.waited
        };
        (self.began.max(from), ended.min(until))
    }
}

pub fn waited(state_dir: &Path, from: Timestamp, until: Timestamp) -> Option<SignedDuration> {
    match read(state_dir, from, until) {
        Ok(waited) => {
            tracing::info!(
                name: "trial.waited_for_room",
                waited_ms = waited.as_millis() as i64,
                "trial.waited_for_room"
            );
            Some(waited)
        }
        Err(error) => {
            tracing::warn!(
                name: "trial.room_waits_unread",
                why = %format!("{error:#}"),
                "trial.room_waits_unread"
            );
            None
        }
    }
}

pub fn read(state_dir: &Path, from: Timestamp, until: Timestamp) -> Result<SignedDuration> {
    let reader = logdb::Reader::open(&wf::log_path(state_dir), None)?;
    let mut waits: BTreeMap<String, Heard> = BTreeMap::new();
    for (name, over) in [
        (WAITS_FOR_ROOM_EVENT, false),
        (FOUND_ROOM_EVENT, true),
        (LEFT_WITHOUT_ROOM_EVENT, true),
    ] {
        for row in reader.events(&logdb::Filter {
            name: Some(name.to_owned()),
            limit: u32::MAX,
            ..Default::default()
        })? {
            let (Some(wait), Some(waited_ms)) = (
                row.fields["wait"].as_str(),
                row.fields["waited_ms"].as_i64(),
            ) else {
                continue;
            };
            let logged = Timestamp::from_microsecond(row.at_micros)?;
            let mut heard = Heard::at(logged, SignedDuration::from_millis(waited_ms), over);
            if let Some(before) = waits.remove(wait) {
                heard = before.and(heard);
            }
            waits.insert(wait.to_owned(), heard);
        }
    }
    Ok(covered(
        waits
            .values()
            .map(|heard| heard.span(from, until))
            .collect(),
    ))
}

fn covered(mut spans: Vec<(Timestamp, Timestamp)>) -> SignedDuration {
    spans.sort_unstable();
    let mut covered = SignedDuration::ZERO;
    let mut counted_to = Timestamp::MIN;
    for (began, ended) in spans {
        let began = began.max(counted_to);
        if ended > began {
            covered += ended.duration_since(began);
            counted_to = ended;
        }
    }
    covered
}

pub fn in_seconds(took: SignedDuration) -> String {
    format!("{:#}", SignedDuration::from_secs(took.as_secs()))
}

pub fn told(trial: &experiments::Trial) -> String {
    match trial.waited_for_room() {
        Some(waited) => format!(
            "worked for {}\nwaited for a place on this machine for {}, which counts as no work",
            in_seconds(trial.worked()),
            in_seconds(waited)
        ),
        None => format!(
            "took {}\nhow long it waited for a place on this machine is unknown, since its log cannot be read",
            in_seconds(trial.worked())
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_counts_until_it_ends_and_one_never_heard_of_again_until_it_was_last_heard() {
        use tracing_subscriber::layer::SubscriberExt;

        let state = tempfile::tempdir().unwrap_or_else(|error| panic!("{error}"));
        let mins = SignedDuration::from_mins;
        let (layer, guard) = logdb::open(&wf::log_path(state.path()), "made-up".into(), |error| {
            panic!("{error}")
        })
        .unwrap_or_else(|error| panic!("{error}"));
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            tracing::info!(name: "job.waits_for_room", wait = "over", waited_ms = 0, "job.waits_for_room");
            tracing::info!(name: "job.found_room", wait = "over", waited_ms = 240_000, "job.found_room");
            tracing::info!(name: "job.waits_for_room", wait = "open", waited_ms = 120_000, "job.waits_for_room");
        });
        drop(guard);
        let logged = logdb::Reader::open(&wf::log_path(state.path()), None)
            .and_then(|reader| {
                reader.events(&logdb::Filter {
                    limit: 3,
                    ..Default::default()
                })
            })
            .unwrap_or_else(|error| panic!("{error}"));
        let now = logged
            .iter()
            .filter_map(|row| Timestamp::from_microsecond(row.at_micros).ok())
            .max()
            .unwrap_or_else(|| panic!("nothing was logged"));
        let waited = |from, until| {
            read(state.path(), from, until)
                .unwrap_or_else(|error| panic!("{error:#}"))
                .round(jiff::Unit::Minute)
                .unwrap_or_else(|error| panic!("{error}"))
        };
        assert_eq!(waited(now - mins(60), now + mins(1)), mins(5));
        assert_eq!(waited(now - mins(1), now + mins(1)), mins(2));
        assert_eq!(
            waited(now - mins(60), now + mins(30)),
            mins(4),
            "the process that waited is gone"
        );
    }

    #[test]
    fn the_time_a_busy_machine_takes_to_log_that_a_wait_ended_is_not_waited() {
        let at = |ms| Timestamp::UNIX_EPOCH + SignedDuration::from_millis(ms);
        let refused = Heard::at(at(3), SignedDuration::ZERO, false);
        let found = Heard::at(at(5_040), SignedDuration::from_millis(5_002), true);
        let span = refused.and(found).span(at(0), at(60_000));
        assert_eq!(covered(vec![span]), SignedDuration::from_millis(5_002));
    }

    #[test]
    fn a_moment_in_which_two_jobs_wait_is_waited_once() {
        let at = |second| Timestamp::UNIX_EPOCH + SignedDuration::from_secs(second);
        let spans = |spans: &[(i64, i64)]| {
            covered(
                spans
                    .iter()
                    .map(|(began, ended)| (at(*began), at(*ended)))
                    .collect(),
            )
            .as_secs()
        };
        assert_eq!(spans(&[]), 0);
        assert_eq!(spans(&[(10, 20), (0, 5)]), 15);
        assert_eq!(spans(&[(0, 10), (2, 4), (8, 12)]), 12);
        assert_eq!(
            spans(&[(9, 3)]),
            0,
            "a span outside the window counts nothing"
        );
    }
}
