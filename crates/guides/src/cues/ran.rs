use std::path::{Component, Path, PathBuf};

use wf::first_look::work_tree_holding;
use wf::hook::{Event, Moment};
use wf::report::shell::{
    RanIn, everything_ran_from, everything_ran_in_the_past_with_folders_as_named,
    in_the_checkout_around,
};

use super::paths::own_tree;

const HOME: [&str; 3] = ["~", "$HOME", "${HOME}"];
pub const FILLED_IN_BY_THE_SHELL: [char; 2] = ['$', '`'];
const ANY_FILE: &str = "\u{0}";

pub struct Ran {
    pub it: RanIn,
    pub folder: PathBuf,
}

pub struct Below {
    pub top: PathBuf,
    pub place: PathBuf,
    pub seen_at: PathBuf,
}

pub type InATree<'t> = &'t dyn Fn(PathBuf) -> Option<Below>;

pub fn by_this_call(event: &Event) -> Vec<Ran> {
    let Moment::AfterTool { call, .. } = &event.moment else {
        return Vec::new();
    };
    let Some(command) = event.app.shell_command(call) else {
        return Vec::new();
    };
    let ran = everything_ran_from(command, &event.folder);
    let started_in = where_it_started(&ran, &event.folder);
    let ran = if started_in == event.folder {
        ran
    } else {
        everything_ran_from(command, started_in)
    };
    each_in_its_folder(ran, &event.folder)
}

pub fn by_the_call_to_come(event: &Event) -> Vec<Ran> {
    let Moment::BeforeTool(call) = &event.moment else {
        return Vec::new();
    };
    let command = event.app.shell_command(call).unwrap_or_default();
    each_in_its_folder(everything_ran_from(command, &event.folder), &event.folder)
}

pub fn by_a_past_command(command: &str, folder: &Path) -> Vec<Ran> {
    each_in_its_folder(
        everything_ran_in_the_past_with_folders_as_named(command, folder),
        folder,
    )
}

fn each_in_its_folder(ran: Vec<RanIn>, where_none_is_known: &Path) -> Vec<Ran> {
    ran.into_iter()
        .map(|it| Ran {
            folder: it
                .folder
                .clone()
                .filter(|folder| folder.is_absolute())
                .unwrap_or_else(|| where_none_is_known.to_path_buf()),
            it,
        })
        .collect()
}

fn where_it_started<'f>(ran: &[RanIn], told_after: &'f Path) -> &'f Path {
    let first = ran.iter().find_map(|ran| ran.ran.changes_directory_to());
    let Some(first) = first.and_then(|word| placed(word, told_after)) else {
        return told_after;
    };
    let Ok(moved_by) = first.strip_prefix(told_after) else {
        return told_after;
    };
    if first.is_dir() {
        return told_after;
    }
    told_after
        .ancestors()
        .skip(1)
        .find(|before| {
            let entered = before.join(moved_by);
            entered.is_dir() && told_after.starts_with(entered)
        })
        .unwrap_or(told_after)
}

pub fn placed(word: &str, folder: &Path) -> Option<PathBuf> {
    if let Some(there) = in_the_checkout_around(folder, word) {
        return Some(there);
    }
    let below_home = HOME.iter().find_map(|home| {
        let rest = word.strip_prefix(home)?;
        (rest.is_empty() || rest.starts_with('/')).then(|| rest.trim_start_matches('/'))
    });
    match below_home {
        Some(rest) => Some(std::env::home_dir()?.join(rest)),
        None if word.starts_with(FILLED_IN_BY_THE_SHELL) => None,
        None => Some(folder.join(word)),
    }
}

pub fn in_a_tree_of_ours(place: PathBuf) -> Option<Below> {
    let own = own_tree()?;
    let seen_at = real(place);
    let (tree, place) = work_tree_holding(&seen_at)?;
    (tree.repository == own.repository).then(|| Below {
        top: tree.folder().to_path_buf(),
        place,
        seen_at,
    })
}

pub fn real(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| {
        let mut plain = PathBuf::new();
        for part in path.components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir => {
                    plain.pop();
                }
                other => plain.push(other),
            }
        }
        plain
    })
}

pub fn any_file_in(folder: &Path) -> PathBuf {
    folder.join(ANY_FILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_started_above_the_folder_it_left_the_session_in() {
        let world = tempfile::tempdir().unwrap();
        let top = world.path();
        std::fs::create_dir_all(top.join("vendor/x/src")).unwrap();
        for (command, told_after, started_in) in [
            ("cd vendor/x && ls", "", ""),
            ("cd vendor/x && ls", "vendor/x", ""),
            ("cd ./vendor/x/ && ls", "vendor/x", ""),
            ("cd vendor && cd x/src", "vendor/x/src", ""),
            ("cd x && ls", "vendor/x", "vendor"),
            ("cd ../x && ls", "vendor/x", "vendor/x"),
            ("cd gone; ls", "vendor/x", "vendor/x"),
            ("cd \"$there\" && ls", "vendor/x", "vendor/x"),
            ("ls", "vendor/x", "vendor/x"),
        ] {
            let told_after = top.join(told_after);
            let ran = everything_ran_from(command, &told_after);
            assert_eq!(
                where_it_started(&ran, &told_after),
                top.join(started_in),
                "{command}"
            );
        }
    }
}
