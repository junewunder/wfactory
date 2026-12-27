use anyhow::Context;
use lane::{LaterUnit, NotSure, Revert, Undoing, Undone, undo_ref};
use serde::Serialize;
use tracker::{Ensured, NewUnit, Tracker, Unit, UnitId};

use super::add::{Start, pin_start};
use crate::commands::{Call, open_store};
use crate::like::shell_word;
use crate::output::Render;

pub(super) fn undo(id: UnitId, note: &str, call: Call<'_>) -> anyhow::Result<()> {
    let mut store = open_store(call.state_dir, call.now)?;
    let tracker = Tracker::new(&mut store);
    let (unit, _) = tracker.show(id)?;
    if let Some(first) = tracker.undone_by(id)? {
        return call.out.show(&AlreadyUndone::of(&unit, first));
    }
    let repo = call.factory.drafts.map(|drafts| &drafts.repo);
    let root = match repo {
        Some(repo) => repo.root.clone(),
        None => crate::logging::git_toplevel().context(
            "undo takes a unit's commits out of the factory's branch, and this directory is not in a git checkout: run it from the checkout the lanes work",
        )?,
    };
    let branch = crate::checks::default_at(&root, call.factory.branch)?;
    let undone = lane::undo(
        &store,
        &Undoing {
            commits: repo.map_or(&lane::Commits::Wf, |repo| &repo.commits),
            root: &root,
            remote: repo.map(|repo| repo.remote.as_str()),
            branch: &branch,
            git_limit: lane::DEFAULT_GIT_LIMIT,
        },
        &unit,
        note,
    )?;
    let title = format!("Undo unit {id}: {}", unit.title);
    let Some(kind) = call.factory.undoes_with else {
        return call.out.show(&Prepared {
            added: false,
            title,
            undone: Told::of(&unit, &undone),
        });
    };
    let start = match &undone.revert {
        Revert::Made { commit, .. } => Some(Start {
            checkout: root,
            commit: commit.clone(),
        }),
        Revert::Conflicts { .. } | Revert::NotSureWhatIsItsOwn => None,
    };
    let body = body(&unit, note, &branch, &undone);
    let new = NewUnit {
        title: &title,
        body: &body,
        kind,
        starts_from: start.as_ref().map(|start| start.commit.as_str()),
        ..NewUnit::default()
    };
    match Tracker::new(&mut store).add_undo(id, &new, call.now)? {
        Ensured::Exists(first) => call.out.show(&AlreadyUndone::of(&unit, *first)),
        Ensured::Added(added) => {
            if let Some(start) = &start {
                pin_start(start, added)?;
            }
            call.out.show(&Added {
                added: true,
                id: added,
                kind: kind.to_owned(),
                title,
                undone: Told::of(&unit, &undone),
            })
        }
    }
}

fn body(unit: &Unit, note: &str, branch: &str, undone: &Undone) -> String {
    let id = unit.id;
    let mut parts = vec![
        format!(
            "Take what unit {id} landed out of {branch} again, and keep everything that landed after it."
        ),
        format!("## Why\n\n{note}"),
    ];
    parts.push(match &undone.revert {
        Revert::Made { commit, .. } => format!(
            "## Where it stands\n\nThe revert is made and committed as {commit}, where this work starts. It applied with no conflict, but nothing has checked it yet. If nothing else has to change, leave the files as they are and say it is done."
        ),
        Revert::NotSureWhatIsItsOwn => format!(
            "## Where it stands\n\nwf is not sure which commits are unit {id}'s own, so no revert is made and this work starts from the branch as it is. Find out what unit {id} changed, take out only that by hand, and keep the work of others and what was built on top."
        ),
        Revert::Conflicts { files } => format!(
            "## Where it stands\n\nThe revert conflicts with what landed since, so none of it is made and this work starts from the branch as it is. Take the change out by hand, and keep what later work built on top. The files that conflict:\n{}",
            listed(files)
        ),
    });
    parts.push(format!(
        "## What unit {id} landed\n\n{:?}, on the branch as {}. {}",
        unit.title,
        undone.landed.join(", "),
        if undone.commits.is_empty() {
            String::from("wf is sure of no commit that it is this unit's own.")
        } else {
            format!(
                "The commits wf is sure are its own:\n{}",
                listed(&undone.commits)
            )
        }
    ));
    if !undone.not_sure.is_empty() {
        let lines: Vec<String> = undone.not_sure.iter().map(not_sure_line).collect();
        parts.push(format!(
            "The commits wf is not sure of, and why:\n{}",
            listed(&lines)
        ));
    }
    if !undone.reports.is_empty() {
        let reports: Vec<String> = undone
            .reports
            .iter()
            .map(|report| {
                let fence = lane::fence_around(report);
                format!("{fence}text\n{}\n{fence}", report.trim_end())
            })
            .collect();
        parts.push(format!(
            "## What unit {id} reported\n\n{}",
            reports.join("\n\n")
        ));
    }
    parts.push(if undone.later.is_empty() {
        format!("No unit that landed after unit {id} touched the same files.")
    } else {
        format!(
            "## Later units that touched the same files\n\n{}",
            listed(&undone.later.iter().map(later_line).collect::<Vec<_>>())
        )
    });
    parts.join("\n\n")
}

fn not_sure_line(not_sure: &NotSure) -> String {
    format!("{}: {}", not_sure.commit, not_sure.why)
}

fn listed(lines: &[String]) -> String {
    lines
        .iter()
        .map(|line| format!("- {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn later_line(later: &LaterUnit) -> String {
    format!(
        "unit {} {:?}, landed as {}: {}",
        later.unit,
        later.title,
        later.landed,
        later.files.join(", ")
    )
}

#[derive(Debug, Serialize)]
struct Later {
    id: UnitId,
    title: String,
    landed: String,
    files: Vec<String>,
}

#[derive(Debug, Serialize)]
struct Doubted {
    commit: String,
    why: String,
}

#[derive(Debug, Serialize)]
struct Told {
    undoes: UnitId,
    landed: Vec<String>,
    commits: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    not_sure: Vec<Doubted>,
    branch_at: String,
    revert: Option<String>,
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    conflicts: Vec<String>,
    later: Vec<Later>,
    #[serde(skip)]
    lines: Vec<String>,
}

impl Told {
    fn of(unit: &Unit, undone: &Undone) -> Told {
        let (revert, conflicts) = match &undone.revert {
            Revert::Made { commit, .. } => (Some(commit.clone()), Vec::new()),
            Revert::Conflicts { files } => (None, files.clone()),
            Revert::NotSureWhatIsItsOwn => (None, Vec::new()),
        };
        let git_ref = revert.as_ref().map(|_| undo_ref(unit.id));
        let mut lines = vec![format!(
            "undoes unit {} {:?}, landed as {}",
            unit.id,
            unit.title,
            undone.landed.join(", ")
        )];
        let does = if revert.is_some() {
            "takes out"
        } else {
            "is sure of"
        };
        lines.extend(
            undone
                .commits
                .iter()
                .map(|commit| format!("  {does} {commit}")),
        );
        lines.extend(
            undone
                .not_sure
                .iter()
                .map(|not_sure| format!("  is not sure of {}", not_sure_line(not_sure))),
        );
        if let (Some(revert), Some(git_ref)) = (&revert, &git_ref) {
            lines.push(format!("the revert is {revert}, kept at {git_ref}"));
        } else if undone.revert == Revert::NotSureWhatIsItsOwn {
            lines.push(format!(
                "wf is not sure which commits are unit {}'s own, so no revert was made",
                unit.id
            ));
        } else {
            lines.push(format!(
                "the revert conflicts in {}, so none was made",
                conflicts.join(", ")
            ));
        }
        lines.extend(
            undone
                .later
                .iter()
                .map(|later| format!("the same files changed later in {}", later_line(later))),
        );
        Told {
            undoes: unit.id,
            landed: undone.landed.clone(),
            commits: undone.commits.clone(),
            not_sure: undone
                .not_sure
                .iter()
                .map(|not_sure| Doubted {
                    commit: not_sure.commit.clone(),
                    why: not_sure.why.to_string(),
                })
                .collect(),
            branch_at: undone.tip.clone(),
            revert,
            git_ref,
            conflicts,
            later: undone
                .later
                .iter()
                .map(|later| Later {
                    id: later.unit,
                    title: later.title.clone(),
                    landed: later.landed.clone(),
                    files: later.files.clone(),
                })
                .collect(),
            lines,
        }
    }
}

#[derive(Debug, Serialize)]
struct Added {
    added: bool,
    id: UnitId,
    title: String,
    kind: String,
    #[serde(flatten)]
    undone: Told,
}

impl Render for Added {
    fn human(&self) -> String {
        let mut lines = vec![format!(
            "added unit {} of kind {}: {}",
            self.id, self.kind, self.title
        )];
        lines.extend(self.undone.lines.iter().cloned());
        lines.push(String::from(if self.undone.revert.is_some() {
            "it starts from the revert"
        } else {
            "it starts from the branch, and its session takes the change out"
        }));
        lines.join("\n")
    }
}

#[derive(Debug, Serialize)]
struct Prepared {
    added: bool,
    title: String,
    #[serde(flatten)]
    undone: Told,
}

impl Render for Prepared {
    fn human(&self) -> String {
        let mut lines = vec![String::from(
            "no unit was added: the factory names no kind for this, which Factory::undoes_with does",
        )];
        lines.extend(self.undone.lines.iter().cloned());
        if let Some(git_ref) = &self.undone.git_ref {
            lines.push(format!(
                "to queue it yourself, name a kind whose program takes it: tracker add {} --from {git_ref} --kind KIND",
                shell_word(&self.title)
            ));
        }
        lines.join("\n")
    }
}

#[derive(Debug, Serialize)]
struct AlreadyUndone {
    added: bool,
    undoes: UnitId,
    unit: Unit,
}

impl AlreadyUndone {
    fn of(undone: &Unit, first: Unit) -> AlreadyUndone {
        AlreadyUndone {
            added: false,
            undoes: undone.id,
            unit: first,
        }
    }
}

impl Render for AlreadyUndone {
    fn human(&self) -> String {
        format!(
            "not added: unit {} {:?} ({}) already undoes unit {}. If it should not be the one, drop it while it has not landed, or undo it once it has",
            self.unit.id, self.unit.title, self.unit.state, self.undoes
        )
    }
}
