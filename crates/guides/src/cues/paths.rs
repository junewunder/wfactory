use std::cmp::Reverse;
use std::path::{Component, Path, PathBuf};

use globset::{GlobBuilder, GlobMatcher};
use together::Changed;
use wf::first_look::{WorkTree, work_tree_holding};
use wf::hook::{Ended, Event, Moment};

use super::{By, Called, Distance, Kind, Told, that_may_apply};
use crate::checkout;
use crate::guide::Guide;
use crate::personal::ForSession;

pub const KIND: Kind = Kind {
    key: "paths",
    fault,
    may_call: |event| !called_for(event).is_empty(),
    called_for: |event| Ok(called_for(event)),
};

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
    let own = ForSession::at(event.step);
    edited_in_our_trees(event)
        .into_iter()
        .flat_map(|(tree, path)| called_for_by_an_edit_of(&path, &tree, &own))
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
    let edited = event.app.edited_files(call);
    if edited.is_empty() {
        return Vec::new();
    }
    let Some(own) = own_tree() else {
        return Vec::new();
    };
    edited
        .into_iter()
        .filter_map(|file| {
            let named = event.folder.join(file);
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

pub fn called_for_by_changes(event: &Event, changed: &[Changed]) -> Vec<Called> {
    let Some(tree) = changed
        .first()
        .and_then(|changed| tree_of_ours_around(&changed.work_tree))
    else {
        return Vec::new();
    };
    let paths = || changed.iter().map(|changed| changed.path.as_path());
    that_may_apply(&ForSession::at(event.step), &tree, paths())
        .into_iter()
        .filter_map(|guide| {
            let (distance, path) = closest(paths(), distance_from(&guide))?;
            Some(Called {
                guide,
                by: By::Path(path.to_path_buf()),
                distance,
                told: Told::ClosestFirst,
            })
        })
        .collect()
}

fn called_for_by_an_edit_of(path: &Path, tree: &WorkTree, own: &ForSession) -> Vec<Called> {
    that_may_apply(own, tree, [path])
        .into_iter()
        .filter_map(|guide| {
            Some(Called {
                distance: distance_from(&guide)(path)?,
                guide,
                by: By::Path(path.to_path_buf()),
                told: Told::ClosestFirst,
            })
        })
        .collect()
}

pub fn what_it_is_about(guide: &Guide) -> impl Fn(&Path) -> bool + use<> {
    matching(guide.folder(), guide.called_for_by(KIND.key))
}

fn distance_from(guide: &Guide) -> impl Fn(&Path) -> Option<Distance> + use<> {
    distance_to(guide.folder(), guide.called_for_by(KIND.key))
}

pub fn matching(folder: &Path, globs: &[String]) -> impl Fn(&Path) -> bool + use<> {
    let distance_to = distance_to(folder, globs);
    move |path| distance_to(path).is_some()
}

pub fn closest<'p>(
    paths: impl Iterator<Item = &'p Path>,
    distance_to: impl Fn(&Path) -> Option<Distance>,
) -> Option<(Distance, &'p Path)> {
    paths
        .filter_map(|path| Some((distance_to(path)?, path)))
        .min_by_key(|(distance, _)| *distance)
}

pub fn distance_to(folder: &Path, globs: &[String]) -> impl Fn(&Path) -> Option<Distance> + use<> {
    let folder = folder.to_path_buf();
    let globs: Vec<(GlobMatcher, Written)> = globs
        .iter()
        .filter_map(|glob| Some((matcher(glob).ok()?, Written::of(glob))))
        .collect();
    move |path| {
        let below = path.strip_prefix(&folder).ok()?;
        let parts = below.components().count();
        globs
            .iter()
            .filter(|(matcher, _)| matcher.is_match(below))
            .map(|(_, written)| Distance {
                parts_left_open: parts.saturating_sub(written.parts_named_first),
                said_of_those: Reverse(written.said_after_them),
            })
            .min()
    }
}

struct Written {
    parts_named_first: usize,
    said_after_them: usize,
}

impl Written {
    fn of(glob: &str) -> Written {
        let parts = || glob.split('/');
        let is_a_name = |part: &&str| !part.contains(['*', '?', '[', ']', '{', '}', '\\']);
        let said = |part: &str| match part {
            name if is_a_name(&name) => 2,
            partly if partly.contains(char::is_alphanumeric) => 1,
            _ => 0,
        };
        Written {
            parts_named_first: parts().take_while(is_a_name).count(),
            said_after_them: parts().skip_while(is_a_name).map(said).sum(),
        }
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
    fn a_glob_that_leaves_less_of_the_path_open_is_closer() {
        let path = Path::new("crates/[id]/src/schema.rs");
        let distance = |folder: &str, glob: &str| {
            distance_to(Path::new(folder), &[glob.to_owned()])(path)
                .unwrap_or_else(|| panic!("{folder} {glob}"))
        };
        let closest_first = [
            distance("crates/[id]", "src/schema.rs"),
            distance("crates/[id]", "src/*.rs"),
            distance("crates/[id]/src", "*"),
            distance("crates/[id]", "**/schema.rs"),
            distance("crates/[id]", "**/*.rs"),
            distance("crates/[id]", "**"),
            distance("", "crates/**"),
        ];
        assert!(
            closest_first.is_sorted_by(|a, b| a < b),
            "{closest_first:?}"
        );
        assert_eq!(
            distance("crates/[id]", "src/*"),
            distance("crates/[id]/src", "**")
        );
        let globs = ["**", "src/schema.rs"].map(str::to_owned);
        assert_eq!(
            distance_to(Path::new("crates/[id]"), &globs)(path),
            Some(Distance::default()),
            "the closest of its globs counts"
        );
    }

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
