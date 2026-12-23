use std::path::PathBuf;

use anyhow::Context;
use serde::Serialize;
use tracker::{Ensured, Need, NewUnit, On, Unit, UnitId};

use super::needs::{need_line, refuse_unregistered_probes};
use super::units::describe;
use crate::commands::Call;
use crate::like::{Earlier, Given};
use crate::output::Render;

pub(super) fn add(
    given: &Given<'_>,
    like: Option<UnitId>,
    needs: &[On],
    from: Option<&str>,
    key: Option<&str>,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let now = call.now;
    refuse_unregistered_probes(needs, call.factory.probes)?;
    let start = from.map(|rev| resolve_start("--from", rev)).transpose()?;
    let earlier = like
        .map(|id| call.tracker(|tracker| Ok(tracker.show(id)?.0)))
        .transpose()?;
    let filled = given.filled_from(earlier.as_ref())?;
    let new = NewUnit {
        title: &filled.title,
        body: &filled.body,
        kind: &filled.kind,
        needs,
        starts_from: start.as_ref().map(|start| start.commit.as_str()),
        payload: filled.payload.as_ref(),
        labels: &filled.labels,
        priority: filled.priority,
    };
    let (ensured, needs) = call.tracker(|tracker| {
        let ensured = match (&earlier, key) {
            (Some(earlier), key) => tracker.add_like(earlier.id, key, &new, now)?,
            (None, Some(key)) => tracker.ensure(key, &new, now)?,
            (None, None) => Ensured::Added(tracker.add_unit(&new, now)?),
        };
        let needs = tracker.needs(ensured.id(), now)?;
        Ok((ensured, needs))
    })?;
    match ensured {
        Ensured::Exists(unit) => call.out.show(&AlreadyOpen {
            added: false,
            unit: *unit,
        }),
        Ensured::Added(id) => {
            if let Some(start) = &start {
                pin_start(start, id)?;
            }
            call.out.show(&Added {
                added: true,
                id,
                needs,
                starts_from: start.map(|start| start.commit),
                key: key.map(str::to_owned),
                like: earlier.map(|earlier| Earlier::of(earlier, key)),
                title: filled.title,
                kind: filled.kind,
                labels: filled.labels,
                priority: filled.priority,
            })
        }
    }
}

pub(super) struct Start {
    pub(super) checkout: PathBuf,
    pub(super) commit: String,
}

pub(super) fn resolve_start(named_by: &str, rev: &str) -> anyhow::Result<Start> {
    let checkout = crate::logging::git_toplevel().with_context(|| {
        format!(
            "{named_by} names a commit in the factory's checkout, and this directory is not in a git checkout: run tracker add from the checkout the lanes work"
        )
    })?;
    let resolved = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{rev}^{{commit}}"))
        .current_dir(&checkout)
        .output()
        .with_context(|| format!("cannot run git in {}", checkout.display()))?;
    let commit = String::from_utf8_lossy(&resolved.stdout).trim().to_owned();
    if !resolved.status.success() || commit.is_empty() {
        anyhow::bail!(
            "{named_by} {rev:?} does not resolve to a commit in {}: name a branch, tag or commit id that git rev-parse finds there",
            checkout.display()
        );
    }
    Ok(Start { checkout, commit })
}

pub(super) fn pin_start(start: &Start, id: UnitId) -> anyhow::Result<()> {
    let name = lane::start_ref(id);
    let pinned = std::process::Command::new("git")
        .args(["update-ref", &name, &start.commit])
        .current_dir(&start.checkout)
        .output()
        .with_context(|| format!("cannot run git in {}", start.checkout.display()))?;
    if !pinned.status.success() {
        anyhow::bail!(
            "unit {id} was added to start from {}, but writing {name} to keep that commit failed: {}",
            start.commit,
            String::from_utf8_lossy(&pinned.stderr).trim()
        );
    }
    Ok(())
}

#[derive(Debug, Serialize)]
struct Added {
    added: bool,
    id: UnitId,
    title: String,
    kind: String,
    needs: Vec<Need>,
    starts_from: Option<String>,
    key: Option<String>,
    labels: Vec<String>,
    priority: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    like: Option<Earlier>,
}

impl Render for Added {
    fn human(&self) -> String {
        let mut lines = vec![format!("added unit {}: {}", self.id, self.title)];
        lines.extend(self.like.iter().flat_map(Earlier::lines));
        lines.extend(self.key.iter().map(|key| format!("key: {key}")));
        if !self.labels.is_empty() {
            lines.push(format!("labels: {}", self.labels.join(" ")));
        }
        if self.priority != 0 {
            lines.push(format!("priority: {}", self.priority));
        }
        lines.extend(
            self.starts_from
                .iter()
                .map(|commit| format!("starts from {commit}")),
        );
        lines.extend(self.needs.iter().map(need_line));
        lines.join("\n")
    }
}

#[derive(Debug, Serialize)]
struct AlreadyOpen {
    added: bool,
    unit: Unit,
}

impl Render for AlreadyOpen {
    fn human(&self) -> String {
        format!(
            "not added: unit {} {:?} has key {} and is still open\n{}",
            self.unit.id,
            self.unit.title,
            self.unit.key.as_deref().unwrap_or_default(),
            describe(&self.unit)
        )
    }
}
