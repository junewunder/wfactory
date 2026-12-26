use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use instructions::{BesideCode, Session, not_loaded};
use together::Changed;
use wf::first_look::WorkTree;
use wf::hook::{App, Event};

use crate::cues::paths::{distance_to, edited_in_our_trees, tree_of_ours_around};
use crate::cues::{By, Called, Distance, Told};
use crate::document::Named;
use crate::guide::{BODY_MAX_WORDS, Guide};

pub fn may_call(event: &Event) -> bool {
    called_for(event).map_or(true, |called| !called.is_empty())
}

pub fn called_for(event: &Event) -> anyhow::Result<Vec<Called>> {
    let mut by_tree: BTreeMap<String, (WorkTree, Vec<PathBuf>)> = BTreeMap::new();
    for (tree, path) in edited_in_our_trees(event) {
        let its = by_tree
            .entry(tree.top.clone())
            .or_insert((tree, Vec::new()));
        its.1.push(path);
    }
    let mut called = Vec::new();
    for (tree, paths) in by_tree.values() {
        called.extend(called_for_in(
            event,
            tree,
            paths.iter().map(PathBuf::as_path),
        )?);
    }
    Ok(called)
}

pub fn called_for_by_changes(event: &Event, changed: &[Changed]) -> anyhow::Result<Vec<Called>> {
    match changed
        .first()
        .and_then(|changed| tree_of_ours_around(&changed.work_tree))
    {
        Some(tree) => called_for_in(event, &tree, changed.iter().map(|it| it.path.as_path())),
        None => Ok(Vec::new()),
    }
}

fn called_for_in<'c>(
    event: &Event,
    tree: &WorkTree,
    changed: impl Iterator<Item = &'c Path>,
) -> anyhow::Result<Vec<Called>> {
    let app = match event.app {
        App::ClaudeCode => instructions::App::ClaudeCode,
        App::Codex => instructions::App::Codex,
        App::Cursor => instructions::App::Cursor,
        _ => return Ok(Vec::new()),
    };
    let started_in = folder_in(tree, &event.folder);
    let session = Session {
        app,
        started_in: started_in.as_deref(),
    };
    let changed: Vec<&str> = changed.filter_map(Path::to_str).collect();
    Ok(not_loaded(tree.folder(), session, &changed)?
        .into_iter()
        .filter_map(|(found, path)| {
            let path = PathBuf::from(path);
            let as_far_as_can_be = Distance {
                parts_left_open: path.components().count(),
                ..Distance::default()
            };
            Some(Called {
                guide: Guide::of_instructions(&found.path, given_from(&found)?),
                distance: distance_to(Path::new(""), &found.about)(&path)
                    .unwrap_or(as_far_as_can_be),
                by: By::Path(path),
                told: Told::AfterThoseInTheOrderCalled,
            })
        })
        .collect())
}

fn folder_in(tree: &WorkTree, folder: &Path) -> Option<String> {
    let started = folder.canonicalize().ok()?;
    let around = WorkTree::around(&started)?;
    let below = started.strip_prefix(tree.folder()).ok()?;
    (around.top == tree.top).then(|| below.to_str().map(str::to_owned))?
}

fn given_from(found: &BesideCode) -> Option<String> {
    let given = Named::whole(&found.path).given_from(&found.text).ok()?;
    Some(if found.words > BODY_MAX_WORDS {
        given
    } else {
        format!("From {}:\n\n{given}", found.path)
    })
}
