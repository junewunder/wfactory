use jiff::{SignedDuration, Timestamp};
use machines::draft_close::{Event, State};
use machines::{Machine, step};
use rusqlite::{OptionalExtension, params};
use store::Store;
use tracker::{Fence, FencePullRequest, UnitId};

use crate::fence::{Site, fence_key};
use crate::{Error, Setup};

struct DraftClose {
    unit: UnitId,
    claim: String,
    number: i64,
    url: String,
    note: String,
}

pub(crate) fn failed(store: &Store, fence: &Fence, why: &str, now: Timestamp) -> Result<(), Error> {
    let Some(pull) = &fence.pull_request else {
        return Ok(());
    };
    DraftClose {
        unit: fence.unit,
        claim: fence.claim.clone(),
        number: i64::try_from(pull.number).map_err(|_| tracker::Error::Corrupt {
            id: fence.unit,
            column: "fence.pull_request",
            value: pull.number.to_string(),
        })?,
        url: pull.url.clone(),
        note: why.to_owned(),
    }
    .moved(store, State::INITIAL, Event::Failed, now)
}

impl DraftClose {
    fn moved(
        &self,
        store: &Store,
        from: State,
        event: Event,
        retry_after: Timestamp,
    ) -> Result<(), Error> {
        let to = step(from, event).map_err(store::Error::from)?;
        let unit = self.unit.0;
        let changed = match to {
            State::Pending => store.sql()?.execute(
                "INSERT INTO draft_close (unit, claim, pull_request, url, note, retry_after)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (unit) DO UPDATE SET retry_after = excluded.retry_after
                 WHERE claim = excluded.claim AND pull_request = excluded.pull_request",
                params![
                    unit,
                    self.claim,
                    self.number,
                    self.url,
                    self.note,
                    retry_after.as_millisecond()
                ],
            )?,
            State::Clear => store.sql()?.execute(
                "DELETE FROM draft_close WHERE unit = ?1 AND claim = ?2 AND pull_request = ?3",
                params![unit, self.claim, self.number],
            )?,
        };
        if changed > 0 {
            tracing::info!(name: "draft_close.moved", machine = State::NAME, unit, number = self.number, url = self.url, from = %from, event = %event, to = %to, "draft_close.moved");
        }
        Ok(())
    }

    fn close(&self, store: &Store, site: &Site<'_>) -> Result<bool, Error> {
        let mut fence = tracker::fence_of(store.sql()?, self.unit)?
            .ok_or(tracker::Error::NoFence { id: self.unit })?;
        let pull = FencePullRequest {
            number: u64::try_from(self.number).map_err(|_| tracker::Error::Corrupt {
                id: self.unit,
                column: "draft_close.pull_request",
                value: self.number.to_string(),
            })?,
            url: self.url.clone(),
        };
        if fence.claim != self.claim
            || fence
                .pull_request
                .as_ref()
                .is_some_and(|current| current != &pull)
        {
            return Ok(false);
        }
        fence.pull_request = Some(pull);
        site.close_pull_request(&fence_key(&fence), &fence, &self.note)
    }
}

pub(crate) fn tidy(setup: &Setup<'_>, now: Timestamp) -> Result<(), Error> {
    let gh = setup.settings.gh.impatient();
    let site = Site {
        gh: &gh,
        ..crate::run::fence_site(&setup.settings, &setup.repo, now)
    };
    retry(setup.store, &site, None).map(|_| ())
}

#[derive(Debug)]
pub(crate) enum Retried {
    Clear,
    StillOpen { why: Option<Error> },
}

pub(crate) fn retry(store: &Store, site: &Site<'_>, key: Option<&str>) -> Result<Retried, Error> {
    let units = store
        .sql()?
        .prepare(
            "SELECT draft_close.unit FROM draft_close JOIN unit ON unit.id = draft_close.unit
             WHERE unit.state NOT IN ('claimed', 'parking', 'dropping', 'requeueing') AND ((?1 IS NULL AND retry_after <= ?2) OR unit.key = ?1)
             ORDER BY draft_close.unit",
        )?
        .query_map(params![key, site.now.as_millisecond()], |row| {
            row.get(0).map(UnitId)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut retried = Retried::Clear;
    for unit in units {
        if site.gh.backoff.file().is_some_and(|path| {
            crate::read_github(path)
                .backing_off(site.gh.clock.now())
                .is_some()
        }) {
            return Ok(Retried::StillOpen { why: None });
        }
        match retry_one(store, site, unit) {
            Ok(true) => {}
            Ok(false) | Err(Error::NameTaken { .. }) => {
                retried = Retried::StillOpen { why: None };
            }
            Err(error) => {
                tracing::warn!(name: "fence.not_closed", unit = unit.0, why = %error, "fence.not_closed");
                retried = Retried::StillOpen { why: Some(error) };
            }
        }
    }
    Ok(retried)
}

fn retry_one(store: &Store, site: &Site<'_>, unit: UnitId) -> Result<bool, Error> {
    let _lock = crate::work::hold(store.state_dir(), "drafts", &unit.to_string())?;
    let pending = store
        .sql()?
        .query_row(
            "SELECT claim, pull_request, url, note, retry_after FROM draft_close WHERE unit = ?1",
            [unit.0],
            |row| {
                Ok((
                    DraftClose {
                        unit,
                        claim: row.get(0)?,
                        number: row.get(1)?,
                        url: row.get(2)?,
                        note: row.get(3)?,
                    },
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((draft, after)) = pending else {
        return Ok(true);
    };
    if after > site.now.as_millisecond() {
        return Ok(false);
    }
    let _span = tracing::info_span!(
        "draft_close",
        unit = unit.0,
        number = draft.number,
        claim = draft.claim
    )
    .entered();
    let closed = draft.close(store, site);
    let (event, retry_after) = match &closed {
        Ok(true) => (Event::Closed, site.now),
        Ok(false) => (Event::NoLongerNeeded, site.now),
        Err(error) if error.is_githubs_rate_limit() => (Event::Failed, site.now),
        Err(_) => (
            Event::Failed,
            site.now
                .saturating_add(SignedDuration::from_mins(1))
                .unwrap_or(site.now),
        ),
    };
    draft.moved(store, State::Pending, event, retry_after)?;
    closed.map(|_| true)
}
