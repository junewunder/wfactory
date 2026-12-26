use std::time::Duration;

use jiff::{SignedDuration, Timestamp};
use rusqlite::params;
use store::Store;
use tracker::{Fence, Tracker, UnitId};

use crate::claim_part::{ClaimStands, body_of, part, shown_login, told_in, with_part};
use crate::fence::{Site, fence_key};
use crate::{Error, Setup};

const CONFIRMED_EVERY: SignedDuration = SignedDuration::from_hours(24);
const TRIED_AGAIN_AFTER: SignedDuration = SignedDuration::from_hours(1);
const LONGEST_CALL: Duration = Duration::from_secs(15);

enum Confirmation {
    Written { number: u64 },
    NothingToWrite,
    TakenOver { fence: Fence, why: String },
}

pub(crate) fn tidy(setup: &mut Setup<'_>, now: Timestamp) -> Result<(), Error> {
    let mut gh = setup.settings.gh.impatient();
    gh.limit = gh.limit.min(LONGEST_CALL);
    let site = Site {
        gh: &gh,
        ..crate::run::fence_site(&setup.settings, &setup.repo, now)
    };
    for unit in due(setup.store, now)? {
        if gh.backoff.file().is_some_and(|path| {
            crate::read_github(path)
                .backing_off(gh.clock.now())
                .is_some()
        }) {
            return Ok(());
        }
        if takes_the_turn(setup.store, unit, now)?
            && let Confirmation::TakenOver { fence, why } = confirm(setup.store, &site, unit, None)
        {
            Tracker::new(setup.store).lose_at_rest(&fence, &why, now)?;
        }
    }
    Ok(())
}

pub(crate) fn opened(store: &Store, unit: UnitId, now: Timestamp) -> Result<(), Error> {
    next_due(store, unit, now, CONFIRMED_EVERY)
}

pub(crate) fn confirm_a_takeover(store: &Store, site: &Site<'_>, unit: UnitId) {
    confirm(store, site, unit, Some(ClaimStands::BeingWorked));
}

fn due(store: &Store, now: Timestamp) -> Result<Vec<UnitId>, Error> {
    Ok(store
        .sql()?
        .prepare_cached(
            "SELECT fence.unit FROM fence JOIN unit ON unit.id = fence.unit
             LEFT JOIN claim_confirmation ON claim_confirmation.unit = fence.unit
             WHERE fence.pull_request IS NOT NULL AND unit.state NOT IN ('done', 'dropped')
             AND coalesce(claim_confirmation.due_at, 0) <= ?1
             ORDER BY fence.unit",
        )?
        .query_map([now.as_millisecond()], |row| row.get(0).map(UnitId))?
        .collect::<Result<_, _>>()?)
}

fn takes_the_turn(store: &Store, unit: UnitId, now: Timestamp) -> Result<bool, Error> {
    let changed = store.sql()?.execute(
        "INSERT INTO claim_confirmation (unit, due_at) VALUES (?1, ?2)
         ON CONFLICT (unit) DO UPDATE SET due_at = excluded.due_at WHERE due_at <= ?3",
        params![
            unit.0,
            after(now, TRIED_AGAIN_AFTER).as_millisecond(),
            now.as_millisecond()
        ],
    )?;
    Ok(changed > 0)
}

fn next_due(
    store: &Store,
    unit: UnitId,
    now: Timestamp,
    wait: SignedDuration,
) -> Result<(), Error> {
    store.sql()?.execute(
        "INSERT INTO claim_confirmation (unit, due_at) VALUES (?1, ?2)
         ON CONFLICT (unit) DO UPDATE SET due_at = excluded.due_at",
        params![unit.0, after(now, wait).as_millisecond()],
    )?;
    Ok(())
}

fn after(now: Timestamp, wait: SignedDuration) -> Timestamp {
    now.saturating_add(wait).unwrap_or(now)
}

fn confirm(
    store: &Store,
    site: &Site<'_>,
    unit: UnitId,
    stands: Option<ClaimStands>,
) -> Confirmation {
    let confirmation = write_the_date(store, site, unit, stands).unwrap_or_else(|error| {
        tracing::warn!(
            name: "fence.not_confirmed",
            unit = unit.0,
            why = %error,
            "fence.not_confirmed"
        );
        Confirmation::NothingToWrite
    });
    if let Confirmation::Written { number } = confirmation {
        tracing::info!(
            name: "fence.confirmed",
            unit = unit.0,
            number,
            "fence.confirmed"
        );
    }
    confirmation
}

fn write_the_date(
    store: &Store,
    site: &Site<'_>,
    unit: UnitId,
    stands: Option<ClaimStands>,
) -> Result<Confirmation, Error> {
    let Some(fence) = tracker::fence_of(store.sql()?, unit)? else {
        return Ok(Confirmation::NothingToWrite);
    };
    let Some(number) = fence.pull_request.as_ref().map(|recorded| recorded.number) else {
        return Ok(Confirmation::NothingToWrite);
    };
    let key = fence_key(&fence);
    if let Err(why) = site.holds(&key, &fence)? {
        tracing::warn!(
            name: "fence.lost_while_waiting",
            unit = unit.0,
            number,
            why,
            "fence.lost_while_waiting"
        );
        let taken_over = match site.taken_over(&key, &fence)? {
            Some(why) if !site.was_merged(number)? => Some(why),
            _ => None,
        };
        next_due(store, unit, site.now, CONFIRMED_EVERY)?;
        return Ok(match taken_over {
            Some(why) => Confirmation::TakenOver { fence, why },
            None => Confirmation::NothingToWrite,
        });
    }
    let dir = &site.repo.root;
    let body = body_of(site.gh, dir, number)?;
    let written = |part: &str| with_part(&body, part);
    if written("").is_none() {
        next_due(store, unit, site.now, CONFIRMED_EVERY)?;
        return Ok(Confirmation::NothingToWrite);
    }
    let login = shown_login(&site.gh.signed_in_login(dir)?);
    let stands = stands
        .or_else(|| told_in(&body)?.stands)
        .unwrap_or(ClaimStands::BeingWorked);
    let part = part(
        login.as_deref(),
        site.gh.factory.as_deref(),
        stands,
        site.now,
    );
    if let Some(body) = written(&part) {
        site.gh
            .run(dir, &["pr", "edit", &number.to_string(), "--body", &body])?;
    }
    next_due(store, unit, site.now, CONFIRMED_EVERY)?;
    Ok(Confirmation::Written { number })
}
