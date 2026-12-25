use jiff::SignedDuration;
use serde::Serialize;
use tracker::{ParkedIssue, Tracker, Unit, UnitId, UnitOrParkedIssue};

use super::call_off::wait_for_its_end;
use super::drop::LeftOpen;
use super::units::Moved;
use crate::commands::{Call, open_store};
use crate::output::Render;
use crate::unit_name::{UnitName, UnitOrIssue};

pub(super) fn park(
    name: &UnitName,
    length: Option<SignedDuration>,
    note: &str,
    wait: Option<SignedDuration>,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let until = length
        .map(|length| call.now.checked_add(length))
        .transpose()?;
    let named = call.unit_or_issue(name)?;
    let mut store = open_store(call.state_dir, call.now)?;
    let mut tracker = Tracker::new(&mut store).acting(call.acting);
    match named {
        UnitOrIssue::Unit(id) => {
            if until.is_some() {
                return Err(tracker::Error::UnitParkedForALength(id).into());
            }
            let unit = tracker.park(id, note, call.now)?;
            show_parked_unit(&tracker, unit, wait, call)
        }
        UnitOrIssue::Issue(key) => match tracker.park_issue(&key, until, call.now)? {
            UnitOrParkedIssue::Unit(unit) => show_parked_unit(&tracker, *unit, wait, call),
            UnitOrParkedIssue::Issue(parked) => call.out.show(&NowParked(parked)),
        },
    }
}

fn show_parked_unit(
    tracker: &Tracker<'_>,
    unit: Unit,
    wait: Option<SignedDuration>,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let unit = wait_for_its_end(tracker, unit, wait)?;
    call.out.show(&LeftOpen::of(tracker, unit)?)
}

pub(super) fn unpark(name: &UnitName, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let unpark_unit = |id: UnitId| {
        call.acting_tracker(|tracker| tracker.unpark(id, note, call.now))
            .map(|unit| UnitOrParkedIssue::Unit(Box::new(unit)))
    };
    let unparked = match call.unit_or_issue(name)? {
        UnitOrIssue::Unit(id) => unpark_unit(id)?,
        UnitOrIssue::Issue(key) => {
            call.acting_tracker(|tracker| tracker.unpark_issue(&key, call.now))?
        }
    };
    match unparked {
        UnitOrParkedIssue::Unit(unit) => call.out.show(&Moved(*unit)),
        UnitOrParkedIssue::Issue(issue) => call.out.show(&ParkedNoMore(issue)),
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct NowParked(ParkedIssue);

impl Render for NowParked {
    fn human(&self) -> String {
        let ParkedIssue { key, until, .. } = &self.0;
        let ends = match until {
            Some(until) => format!(
                "until {}, or `tracker unpark` before that",
                crate::up::local_time(*until)
            ),
            None => String::from("until `tracker unpark` gives it back"),
        };
        format!("{key} is parked on this machine: no lane here takes it {ends}")
    }
}

#[derive(Debug, Serialize)]
#[serde(transparent)]
struct ParkedNoMore(ParkedIssue);

impl Render for ParkedNoMore {
    fn human(&self) -> String {
        format!(
            "{} is no longer parked: lanes take it in its place, as any other listed issue",
            self.0.key
        )
    }
}
