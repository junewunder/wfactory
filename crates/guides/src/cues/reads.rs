use std::path::PathBuf;

use wf::hook::{Ended, Event, Moment};

use super::ran::{self, Below, Ran, any_file_in, in_a_tree_of_ours, placed};
use super::{By, Called, Kind, Told, paths, that_may_apply};
use crate::personal::ForSession;

pub const KIND: Kind = Kind {
    key: "reads",
    fault: paths::fault,
    may_call: |event| !called_for(event).is_empty(),
    called_for: |event| Ok(called_for(event)),
};

const THE_FOLDER_BEFORE: &str = "-";

enum Read {
    File(PathBuf),
    Folder(PathBuf),
}

fn called_for(event: &Event) -> Vec<Called> {
    let own = ForSession::at(event.step);
    let with_a_tool = read_with_a_tool(event).into_iter();
    let in_the_shell = ran::by_this_call(event);
    with_a_tool
        .chain(in_the_shell.iter().flat_map(read_by))
        .flat_map(|read| called_for_by(read, &own))
        .collect()
}

fn read_with_a_tool(event: &Event) -> Option<Read> {
    match &event.moment {
        Moment::AfterTool {
            call,
            ended: Ended::Answered(_),
        } => event
            .app
            .read_file(call)
            .map(|file| Read::File(event.folder.join(file))),
        _ => None,
    }
}

fn read_by(Ran { it, folder }: &Ran) -> Vec<Read> {
    if let Some(entered) = it.ran.changes_directory_to() {
        return Some(entered)
            .filter(|word| *word != THE_FOLDER_BEFORE)
            .and_then(|word| placed(word, folder))
            .filter(|there| there.is_dir())
            .map(Read::Folder)
            .into_iter()
            .collect();
    }
    let place = |word: &String| placed(word, folder);
    let shown = it.ran.reads();
    let searched = it.ran.searches_in();
    let searched = searched
        .iter()
        .filter_map(place)
        .filter(|path| path.is_file());
    shown
        .iter()
        .filter_map(place)
        .chain(searched)
        .map(Read::File)
        .collect()
}

fn called_for_by(read: Read, own: &ForSession) -> Vec<Called> {
    let (path, is_folder) = match read {
        Read::File(path) => (path, false),
        Read::Folder(path) => (path, true),
    };
    let Some(Below { tree, place }) = in_a_tree_of_ours(path) else {
        return Vec::new();
    };
    let matched = if is_folder {
        any_file_in(&place)
    } else {
        place.clone()
    };
    that_may_apply(own, &tree, [matched.as_path()])
        .into_iter()
        .filter_map(|guide| {
            let distance_to = paths::distance_to(guide.folder(), guide.called_for_by(KIND.key));
            Some(Called {
                distance: distance_to(&matched)?,
                guide,
                by: By::Read(place.clone()),
                told: Told::ClosestFirst,
            })
        })
        .collect()
}
