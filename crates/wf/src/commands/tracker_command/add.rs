use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::Context;
use machines::Machine;
use serde::Serialize;
use tracker::{Ensured, Need, NewUnit, On, Unit, UnitId};

use super::kinds::{kind_when_none_is_given, refuse_a_kind_with_no_program};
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
    pictures: &[PathBuf],
    call: Call<'_>,
) -> anyhow::Result<()> {
    let now = call.now;
    refuse_unregistered_probes(needs, call.factory.probes)?;
    let start = from.map(|rev| resolve_start("--from", rev)).transpose()?;
    let earlier = like
        .map(|id| call.tracker(|tracker| Ok(tracker.show(id)?.0)))
        .transpose()?;
    let mut filled = given.filled_from(earlier.as_ref())?;
    let kind = match kind_to_add(filled.kind, call.factory.kinds) {
        Ok(kind) => kind,
        Err(refused) => {
            let open = key.map(|key| kind_open_under(key, call)).transpose()?;
            open.flatten().ok_or(refused)?
        }
    };
    for link in keep_pictures(call.state_dir, pictures)? {
        if !filled.body.is_empty() {
            filled.body.push_str("\n\n");
        }
        filled.body.push_str(&link);
    }
    let new = NewUnit {
        title: &filled.title,
        body: &filled.body,
        kind: &kind,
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
                kind,
                labels: filled.labels,
                priority: filled.priority,
            })
        }
    }
}

pub(super) fn take_up(
    number: u64,
    note: &str,
    kind: Option<&str>,
    call: Call<'_>,
) -> anyhow::Result<()> {
    let factory = call.factory;
    let drafts = factory
        .drafts
        .context("run tracker take-up from the checkout with the factory's own command")?;
    let kind = match (kind, factory.issue_kinds) {
        (None, [only]) => only.clone(),
        _ => kind_to_add(kind.map(str::to_owned), factory.kinds)?,
    };
    let mut store = crate::commands::open_store(call.state_dir, call.now)?;
    let taken = drafts.take_up(
        &mut tracker::Tracker::new(&mut store),
        number,
        note,
        &kind,
        call.now,
        |prompt| {
            crate::output::step(prompt);
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            Ok(answer)
        },
    )?;
    call.out.show(&taken)
}

impl Render for lane::TakenUp {
    fn human(&self) -> String {
        format!(
            "added unit {} for {} on {} at {}",
            self.id, self.key, self.branch, self.starts_from
        )
    }
}

fn kind_to_add(named: Option<String>, kinds: Option<&[String]>) -> anyhow::Result<String> {
    let Some(kind) = named else {
        return kind_when_none_is_given(kinds).map(str::to_owned);
    };
    refuse_a_kind_with_no_program(&kind, kinds)?;
    Ok(kind)
}

fn kind_open_under(key: &str, call: Call<'_>) -> anyhow::Result<Option<String>> {
    let units = call.tracker(|tracker| tracker.list(None))?;
    Ok(units
        .into_iter()
        .filter(|unit| unit.key.as_deref() == Some(key) && !unit.state.is_final())
        .max_by_key(|unit| unit.id)
        .map(|unit| unit.kind))
}

fn keep_pictures(state_dir: &Path, files: &[PathBuf]) -> anyhow::Result<Vec<String>> {
    anyhow::ensure!(
        files.len() <= lane::PICTURES_AT_MOST,
        "--picture was given {} times, and a session is handed at most {} pictures: leave some out. Nothing was added",
        files.len(),
        lane::PICTURES_AT_MOST
    );
    let mut links = Vec::new();
    for file in files {
        let refused = || {
            format!(
                "cannot take the picture {}: nothing was added",
                file.display()
            )
        };
        let mut bytes = Vec::new();
        std::fs::File::open(file)
            .and_then(|open| {
                let most = u64::try_from(lane::PICTURE_BYTES_AT_MOST).unwrap_or(u64::MAX);
                open.take(most.saturating_add(1)).read_to_end(&mut bytes)
            })
            .with_context(refused)?;
        let kept = lane::keep_picture(state_dir, &bytes).with_context(refused)?;
        let words = file.file_stem().unwrap_or_default().to_string_lossy();
        links.push(lane::picture_link(&kept, &words));
    }
    Ok(links)
}

pub(crate) struct Start {
    pub(crate) checkout: PathBuf,
    pub(crate) commit: String,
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

pub(crate) fn pin_start(start: &Start, id: UnitId) -> anyhow::Result<()> {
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
