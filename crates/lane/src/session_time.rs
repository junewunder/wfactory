use jiff::{SignedDuration, Timestamp};
use jobs::Jobs;
use os::Os;
use rusqlite::params;
use store::Store;
use tracker::UnitId;

use crate::Error;
use crate::check::RunCheck;
use crate::tools::past_its_limit;
use crate::work::CheckRunTag;

const WHOLE_SESSION_TIMES: i32 = 3;

pub fn whole_session_limit(time_limit: SignedDuration, may_run: &[RunCheck]) -> SignedDuration {
    let longest_check = may_run
        .iter()
        .map(|check| check.time_limit)
        .max()
        .unwrap_or(SignedDuration::ZERO);
    time_limit
        .saturating_add(longest_check)
        .saturating_mul(WHOLE_SESSION_TIMES)
}

pub fn session_past_its_limit(limit: SignedDuration, time_limit: SignedDuration) -> String {
    let past = past_its_limit(limit);
    if limit == time_limit {
        past
    } else {
        format!("{past} for the whole session, the time its checks ran or waited included")
    }
}

pub(crate) struct CheckCall {
    id: i64,
}

impl CheckCall {
    pub fn begin(
        store: &Store,
        effect: i64,
        wait: SignedDuration,
        now: Timestamp,
    ) -> Result<CheckCall, Error> {
        let until = now
            .checked_add(wait.max(SignedDuration::ZERO))
            .unwrap_or(now);
        let sql = store.sql()?;
        sql.execute(
            "INSERT INTO session_check_call (effect, started_at, until) VALUES (?1, ?2, ?3)",
            params![effect, now.as_millisecond(), until.as_millisecond()],
        )?;
        Ok(CheckCall {
            id: sql.last_insert_rowid(),
        })
    }

    pub fn end(self, store: &Store, now: Timestamp) {
        let ended = store.sql().map_err(Error::from).and_then(|sql| {
            sql.execute(
                "UPDATE session_check_call SET until = max(started_at, ?1) WHERE id = ?2",
                params![now.as_millisecond(), self.id],
            )
            .map_err(Error::from)
        });
        if let Err(error) = ended {
            tracing::warn!(name: "check.call_not_ended", call = self.id, why = %error, "check.call_not_ended");
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Span {
    from: Timestamp,
    to: Option<Timestamp>,
}

pub(crate) fn check_spans(
    store: &mut Store,
    os: &dyn Os,
    unit: UnitId,
    attempt: u32,
    effect: i64,
) -> Result<Vec<Span>, Error> {
    let mut spans: Vec<Span> = Jobs::new(store, os)
        .tagged_from(&CheckRunTag::of_session(unit, attempt, effect))?
        .into_iter()
        .map(|run| Span {
            from: run.launched_at,
            to: run.ended_at,
        })
        .collect();
    let calls: Vec<(i64, i64)> = store
        .sql()?
        .prepare("SELECT started_at, until FROM session_check_call WHERE effect = ?1")?
        .query_map(params![effect], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let at = |column: &'static str, ms: i64| {
        Timestamp::from_millisecond(ms).map_err(|_| Error::Corrupt {
            effect,
            column,
            value: ms.to_string(),
        })
    };
    for (started_at, until) in calls {
        spans.push(Span {
            from: at("session_check_call.started_at", started_at)?,
            to: Some(at("session_check_call.until", until)?),
        });
    }
    Ok(spans)
}

fn covered(mut spans: Vec<Span>, from: Timestamp, to: Timestamp) -> SignedDuration {
    spans.sort_unstable();
    let mut reached = from;
    let mut covered = SignedDuration::ZERO;
    for span in spans {
        let begins = span.from.max(reached);
        let ends = span.to.map_or(to, |ended| ended.min(to));
        if ends > begins {
            covered = covered.saturating_add(ends.duration_since(begins));
            reached = ends;
        }
    }
    covered
}

pub(crate) struct CheckTime {
    counted_to: Timestamp,
    ran: SignedDuration,
    left_out: SignedDuration,
}

impl CheckTime {
    pub fn since(launched_at: Timestamp) -> CheckTime {
        CheckTime {
            counted_to: launched_at,
            ran: SignedDuration::ZERO,
            left_out: SignedDuration::ZERO,
        }
    }

    pub fn count_to(
        &mut self,
        now: Timestamp,
        ran: SignedDuration,
        spans: Vec<Span>,
    ) -> SignedDuration {
        let awake = ran.saturating_sub(self.ran);
        self.left_out = self
            .left_out
            .saturating_add(covered(spans, self.counted_to, now).min(awake));
        self.counted_to = now;
        self.ran = ran;
        self.left_out
    }
}

#[cfg(test)]
mod tests {
    use jiff::{SignedDuration, Timestamp};

    use super::{CheckTime, Span, covered, session_past_its_limit, whole_session_limit};

    fn at(minute: i64) -> Timestamp {
        Timestamp::UNIX_EPOCH + SignedDuration::from_mins(minute)
    }

    fn span(from: i64, to: impl Into<Option<i64>>) -> Span {
        Span {
            from: at(from),
            to: to.into().map(at),
        }
    }

    const fn mins(minutes: i64) -> SignedDuration {
        SignedDuration::from_mins(minutes)
    }

    #[test]
    fn spans_that_overlap_count_once_and_only_inside_the_time_asked_about() {
        for (spans, expected) in [
            (vec![], 0),
            (vec![span(20, 30), span(0, 5)], 10),
            (vec![span(12, 20), span(15, 18), span(18, 25)], 13),
            (vec![span(0, 100)], 30),
            (vec![span(30, None)], 10),
            (vec![span(50, None), span(41, 60)], 0),
        ] {
            assert_eq!(
                covered(spans.clone(), at(10), at(40)),
                mins(expected),
                "{spans:?}"
            );
        }
    }

    #[test]
    fn a_suspend_while_a_check_runs_is_left_out_of_neither_count() {
        let mut time = CheckTime::since(at(0));
        assert_eq!(
            time.count_to(at(10), mins(10), vec![span(5, None)]),
            mins(5)
        );
        assert_eq!(
            time.count_to(at(71), mins(11), vec![span(5, None)]),
            mins(6),
            "an hour of the 61 minutes was a suspend"
        );
        assert_eq!(time.count_to(at(80), mins(20), vec![span(5, 71)]), mins(6));
    }

    #[test]
    fn a_count_begun_again_from_the_same_spans_reaches_the_same_time() {
        let spans = || vec![span(3, 9), span(8, 14), span(30, 41)];
        let mut stepped = CheckTime::since(at(0));
        let mut last = SignedDuration::ZERO;
        for minute in 1..=50 {
            last = stepped.count_to(at(minute), mins(minute), spans());
        }
        assert_eq!(last, mins(22));
        assert_eq!(
            CheckTime::since(at(0)).count_to(at(50), mins(50), spans()),
            last
        );
    }

    #[test]
    fn the_whole_sessions_limit_is_longer_than_its_own_and_its_words_name_it() {
        let whole = whole_session_limit(mins(90), &[]);
        assert!(whole > mins(90));
        assert_eq!(
            session_past_its_limit(mins(90), mins(90)),
            "ran past its limit of 1h 30m"
        );
        assert_eq!(
            session_past_its_limit(whole, mins(90)),
            "ran past its limit of 4h 30m for the whole session, the time its checks ran or waited included"
        );
    }
}
