use std::path::{Component, Path, PathBuf};

use globset::{GlobBuilder, GlobMatcher};
use wf::first_look::{WorkTree, work_tree_holding};
use wf::hook::{Ended, Event, Moment};

use super::{By, Called, Heard, Judged, Kind, those_called_for};
use crate::checkout;
use crate::guide::Guide;

pub const KIND: Kind = Kind {
    key: "paths",
    fault,
    may_call: |event| !called_for(event).is_empty(),
    called_for: |event| Ok(called_for(event)),
    reaches_a_lane: true,
    is_called_for_by_edits: true,
    judge,
};

fn judge(guide: &Guide, heard: &Heard) -> Judged {
    let globs = guide.called_for_by(KIND.key);
    let (changed, ignored) = match heard {
        Heard::Edit(path) => (std::slice::from_ref(path), [].as_slice()),
        Heard::Command {
            changes, ignored, ..
        } => (changes.as_slice(), ignored.as_slice()),
        Heard::Request(_) | Heard::Finish { .. } => return Judged::HasNoSuchCue,
    };
    if globs.is_empty() {
        return Judged::HasNoSuchCue;
    }
    if !changed.is_empty()
        && let Some(path) = changed.iter().find(|path| what_it_is_about(guide)(path))
    {
        return Judged::Calls(By::Path(path.clone()));
    }
    if !ignored.is_empty()
        && let Some(path) = ignored.iter().find(|path| what_it_is_about(guide)(path))
    {
        return Judged::DoesNot(format!(
            "git ignores {}, and a command that changes an ignored file brings nothing",
            path.display()
        ));
    }
    Judged::DoesNot(match heard {
        Heard::Command { text, .. } if changed.is_empty() && ignored.is_empty() => format!(
            "the words of {text:?} name no file here that it changes, and what a script changes shows only once it ran"
        ),
        _ => {
            let changed: Vec<_> = changed
                .iter()
                .chain(ignored)
                .map(|path| path.display().to_string())
                .collect();
            let folder = match guide.folder() {
                top if top == Path::new("") => String::new(),
                folder => format!(" in {}", folder.display()),
            };
            format!(
                "its paths are {}{folder}, which does not match {}",
                globs.join(", "),
                changed.join(", ")
            )
        }
    })
}

fn matcher(glob: &str) -> Result<GlobMatcher, globset::Error> {
    let glob = GlobBuilder::new(glob).literal_separator(true).build()?;
    Ok(glob.compile_matcher())
}

pub fn fault(glob: &str) -> Option<String> {
    let stays_below = !glob.trim().is_empty()
        && Path::new(glob)
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
    if !stays_below {
        return Some(format!(
            "{glob:?} is no glob below the folder that holds {}: write it relative to that folder, such as src/**",
            checkout::FOLDER
        ));
    }
    if glob.ends_with('/') {
        return Some(format!(
            "{glob:?} names a folder and so matches no file: write {glob}** for every file below it"
        ));
    }
    matcher(glob).err().map(|error| error.to_string())
}

fn called_for(event: &Event) -> Vec<Called> {
    edited_in_our_trees(event)
        .into_iter()
        .flat_map(|(tree, path)| called_for_by_an_edit_of(&path, &tree))
        .collect()
}

pub fn edited_in_our_trees(event: &Event) -> Vec<(WorkTree, PathBuf)> {
    let Moment::AfterTool {
        call,
        ended: Ended::Answered(_),
    } = &event.moment
    else {
        return Vec::new();
    };
    in_our_trees(&event.folder, event.app.edited_files(call))
}

pub fn in_our_trees(folder: &Path, files: Vec<&Path>) -> Vec<(WorkTree, PathBuf)> {
    if files.is_empty() {
        return Vec::new();
    }
    let Some(own) = own_tree() else {
        return Vec::new();
    };
    files
        .into_iter()
        .filter_map(|file| {
            let named = folder.join(file);
            work_tree_holding(&named.canonicalize().unwrap_or(named))
        })
        .filter(|(tree, _)| tree.repository == own.repository)
        .collect()
}

pub fn own_tree() -> Option<WorkTree> {
    WorkTree::around(&std::env::current_dir().ok()?)
}

pub fn tree_of_ours_around(folder: &Path) -> Option<WorkTree> {
    let own = own_tree()?;
    WorkTree::around(folder).filter(|tree| tree.repository == own.repository)
}

pub fn called_for_by_changes(top: &Path, changed: &[&Path]) -> Vec<Called> {
    if changed.is_empty() || tree_of_ours_around(top).is_none() {
        return Vec::new();
    }
    let heard = Heard::Command {
        text: String::new(),
        changes: changed.iter().map(|path| path.to_path_buf()).collect(),
        ignored: Vec::new(),
    };
    those_called_for(checkout::above(top, changed.iter().copied()), |guide| {
        judge(guide, &heard)
    })
}

fn called_for_by_an_edit_of(path: &Path, tree: &WorkTree) -> Vec<Called> {
    let heard = Heard::Edit(path.to_path_buf());
    those_called_for(checkout::above(tree.folder(), [path]), |guide| {
        judge(guide, &heard)
    })
}

pub fn what_it_is_about(guide: &Guide) -> impl Fn(&Path) -> bool + use<> {
    matching(guide.folder(), guide.called_for_by(KIND.key))
}

pub fn matching(folder: &Path, globs: &[String]) -> impl Fn(&Path) -> bool + use<> {
    let folder = folder.to_path_buf();
    let matchers: Vec<GlobMatcher> = globs.iter().filter_map(|glob| matcher(glob).ok()).collect();
    move |path| {
        path.strip_prefix(&folder)
            .is_ok_and(|below| matchers.iter().any(|matcher| matcher.is_match(below)))
    }
}

pub fn that_match_none_of<'a>(globs: &'a [String], files: &[PathBuf]) -> Vec<&'a str> {
    globs
        .iter()
        .filter(|glob| {
            matcher(glob).is_ok_and(|matcher| !files.iter().any(|file| matcher.is_match(file)))
        })
        .map(String::as_str)
        .collect()
}

pub fn that_match_one_of(globs: &[&str], files: Vec<PathBuf>) -> anyhow::Result<Vec<PathBuf>> {
    let matchers = globs
        .iter()
        .map(|glob| matcher(glob))
        .collect::<Result<Vec<GlobMatcher>, _>>()?;
    let is_named = |file: &PathBuf| matchers.iter().any(|matcher| matcher.is_match(file));
    Ok(files.into_iter().filter(is_named).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glob_that_leaves_its_folder_or_can_match_no_file_is_a_fault() {
        for glob in ["src/**", "a.rs", "**/*.{rs,md}"] {
            assert_eq!(fault(glob), None, "{glob}");
        }
        for glob in ["", " ", "/src/**", "../b/**", "./a", "src/", "src/{a"] {
            assert!(fault(glob).is_some(), "{glob}");
        }
    }
}
