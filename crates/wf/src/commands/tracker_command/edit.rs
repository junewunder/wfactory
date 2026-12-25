use std::path::Path;

use anyhow::{Context, bail};
use serde::Serialize;
use tracker::{EarlierText, Edited, NewText, Unit, UnitId};

use super::units::describe;
use crate::commands::Call;
use crate::like::shell_word;
use crate::output::Render;

pub(super) struct NewTextAsked<'a> {
    pub(super) title: Option<&'a str>,
    pub(super) body: Option<&'a str>,
    pub(super) body_file: Option<&'a Path>,
    pub(super) payload: Option<&'a str>,
}

pub(super) fn edit(
    id: UnitId,
    asked: &NewTextAsked<'_>,
    note: &str,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let (unit, _) = call.tracker(|tracker| tracker.show(id))?;
    refuse_what_is_fixed(&unit, asked.payload)?;
    let from_file = asked
        .body_file
        .map(|file| new_body_in(file).context("nothing was changed"))
        .transpose()?;
    let new = NewText {
        title: asked.title,
        body: asked.body.or(from_file.as_deref()),
    };
    let edited = call.acting_tracker(|tracker| tracker.edit(id, &new, note, call.now))?;
    call.out.show(&match edited {
        Edited::Changed { unit, was } => Shown {
            edited: true,
            unit: *unit,
            was: Some(was),
        },
        Edited::AlreadySo(unit) => Shown {
            edited: false,
            unit: *unit,
            was: None,
        },
    })
}

fn new_body_in(file: &Path) -> anyhow::Result<String> {
    std::fs::read_to_string(file)
        .with_context(|| format!("cannot read the new body from {}", file.display()))
}

pub(crate) fn refuse_a_file_not_to_be_found_later(file: &Path) -> anyhow::Result<()> {
    if file.is_relative() {
        bail!(
            "--body-file {} is relative, and a planned command does not run in this directory. Give its whole path: --body-file {}",
            file.display(),
            shell_word(&std::path::absolute(file)?.to_string_lossy())
        );
    }
    new_body_in(file).map(drop)
}

pub(crate) fn refuse_what_is_fixed(unit: &Unit, payload: Option<&str>) -> anyhow::Result<()> {
    let id = unit.id;
    if let Some(issue) = unit.key.as_deref().and_then(lane::issue_of_key) {
        bail!(
            "unit {id} was made from a GitHub issue, and its text is read from there when an attempt starts, so an edit here would not reach it. Nothing was changed. Edit the issue: gh issue edit {} --repo {}",
            issue.number,
            shell_word(&issue.repo)
        );
    }
    if let Some(payload) = payload {
        bail!(
            "the payload of unit {id} is fixed since it was added, because its program and the search for a unit filed twice rest on it. Nothing was changed. To add a unit like this one with another payload, run: tracker add --like {id} --payload {}",
            shell_word(payload)
        );
    }
    Ok(())
}

#[derive(Debug, Serialize)]
struct Shown {
    edited: bool,
    unit: Unit,
    #[serde(skip_serializing_if = "Option::is_none")]
    was: Option<EarlierText>,
}

impl Render for Shown {
    fn human(&self) -> String {
        let unit = describe(&self.unit);
        let Some(was) = &self.was else {
            return format!(
                "nothing to change: unit {} already has this text, so nothing was recorded\n{unit}",
                self.unit.id
            );
        };
        let changed = match (&was.title, &was.body) {
            (Some(_), Some(_)) => "title and body",
            (Some(_), None) => "title",
            _ => "body",
        };
        format!(
            "{changed} changed; tracker show {} has the text as it was\n{unit}",
            self.unit.id
        )
    }
}
