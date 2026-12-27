use jiff::{SignedDuration, Timestamp};
use machines::unit::State;
use serde::Serialize;
use store::Store;
use tracker::{Child, Tracker, Unit, UnitId};

use super::call_off::{said_of, wait_for_its_end};
use super::units::{child_line, describe};
use crate::commands::{Call, open_store};
use crate::output::Render;

pub(super) fn drop_unit(
    id: UnitId,
    note: &str,
    wait: Option<SignedDuration>,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let now = call.now;
    let mut store = open_store(call.state_dir, now)?;
    let mut left = {
        let mut tracker = Tracker::new(&mut store).acting(call.acting);
        let unit = tracker.drop_unit(id, note, now)?;
        let unit = wait_for_its_end(&tracker, unit, wait)?;
        LeftOpen::of(&tracker, unit)?
    };
    if left.unit.state == State::Dropped {
        left.draft = draft_after_drop(&store, call.factory.drafts, id, note, now)?;
    }
    call.out.show(&left)
}

#[derive(Debug, Serialize)]
pub(super) struct LeftOpen {
    #[serde(flatten)]
    unit: Unit,
    open_children: Vec<Child>,
    #[serde(skip_serializing_if = "Option::is_none")]
    draft: Option<DraftAfterDrop>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "draft", rename_all = "snake_case")]
enum DraftAfterDrop {
    Closed { url: String },
    LeftOpen { url: String, why: String },
}

pub const DROP_CLOSES_NO_DRAFT_HERE: &str = "this command knows no factory checkout and GitHub to close it with: close it by hand, or drop units with the factory's own command from its checkout, which closes it";

fn draft_after_drop(
    store: &Store,
    drafts: Option<&lane::Drafts>,
    unit: UnitId,
    note: &str,
    now: Timestamp,
) -> anyhow::Result<Option<DraftAfterDrop>> {
    let Some(recorded) =
        tracker::fence_of(store.sql()?, unit)?.and_then(|fence| fence.pull_request)
    else {
        return Ok(None);
    };
    let Some(drafts) = drafts else {
        return Ok(Some(DraftAfterDrop::LeftOpen {
            url: recorded.url,
            why: String::from(DROP_CLOSES_NO_DRAFT_HERE),
        }));
    };
    let why = format!("the operator dropped wf unit {unit}, which held this issue: {note}");
    Ok(match drafts.close(store, unit, &why, now) {
        Ok(Some(closed)) => Some(DraftAfterDrop::Closed { url: closed.url }),
        Ok(None) => None,
        Err(error) => Some(DraftAfterDrop::LeftOpen {
            url: recorded.url,
            why: format!(
                "closing it failed ({error}). A lane or lander retries it. You can also close it by hand to let the issue go."
            ),
        }),
    })
}

impl LeftOpen {
    pub(super) fn of(tracker: &Tracker<'_>, unit: Unit) -> Result<LeftOpen, tracker::Error> {
        let open_children = tracker
            .children(unit.id)?
            .into_iter()
            .filter(Child::is_open)
            .collect();
        Ok(LeftOpen {
            unit,
            open_children,
            draft: None,
        })
    }
}

impl Render for LeftOpen {
    fn human(&self) -> String {
        let mut lines = vec![describe(&self.unit)];
        lines.extend(said_of(&self.unit));
        match &self.draft {
            Some(DraftAfterDrop::Closed { url }) => {
                lines.push(format!("closed its draft pull request {url}"));
            }
            Some(DraftAfterDrop::LeftOpen { url, why }) => {
                lines.push(format!(
                    "its draft pull request {url} may still be open: {why}"
                ));
            }
            None => {}
        }
        lines.push(match self.open_children.len() {
            0 => return lines.join("\n"),
            1 => String::from("1 child is still open, left as it is:"),
            n => format!("{n} children are still open, left as they are:"),
        });
        lines.extend(self.open_children.iter().map(child_line));
        lines.join("\n")
    }
}
