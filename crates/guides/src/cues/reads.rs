use std::path::{Path, PathBuf};

use wf::hook::{Ended, Event, Moment};

use super::ran::{self, Below, InATree, Ran, any_file_in, in_a_tree_of_ours, placed};
use super::{By, Called, Heard, Judged, Kind, paths, that_may_apply, those_called_for};
use crate::guide::Guide;
use crate::personal::ForSession;

pub const KIND: Kind = Kind {
    key: "reads",
    fault: paths::fault,
    may_call: |event| !called_for(event).is_empty(),
    called_for: |event| Ok(called_for(event)),
    reaches_a_lane: true,
    is_called_for_by_edits: false,
    is_called_for_by_commands_of_a_lane: true,
    judge,
};

const THE_FOLDER_BEFORE: &str = "-";

#[derive(Debug, Clone)]
pub struct Read {
    top: PathBuf,
    place: PathBuf,
    matched: PathBuf,
}

fn judge(guide: &Guide, heard: &Heard) -> Judged {
    let globs = guide.called_for_by(KIND.key);
    let read = match heard {
        Heard::Read(read) => std::slice::from_ref(read),
        Heard::Command { read, .. } => read.as_slice(),
        Heard::Edit { .. } | Heard::Request(_) | Heard::Finish { .. } => {
            return Judged::HasNoSuchCue;
        }
    };
    if globs.is_empty() {
        return Judged::HasNoSuchCue;
    }
    let distance_to = paths::distance_to(guide.folder(), globs);
    let closest = read
        .iter()
        .filter_map(|read| Some((distance_to(&read.matched)?, read)))
        .min_by_key(|(distance, _)| *distance);
    match closest {
        Some((distance, read)) => Judged::Calls {
            by: By::Read(read.place.clone()),
            distance,
        },
        None => Judged::DoesNot(format!(
            "it reads no file and enters no folder that its reads match: {}",
            globs.join(", ")
        )),
    }
}

fn called_for(event: &Event) -> Vec<Called> {
    let own = ForSession::at(event.step);
    read_with_a_tool(event)
        .into_iter()
        .chain(read_in_the_shell(event))
        .flat_map(|read| called_for_by(read, &own))
        .collect()
}

fn read_with_a_tool(event: &Event) -> Option<Read> {
    match &event.moment {
        Moment::AfterTool {
            call,
            ended: Ended::Answered(_),
        } => {
            let file = event.app.read_file(call)?;
            Read::of_a_file(event.folder.join(file), &in_a_tree_of_ours)
        }
        _ => None,
    }
}

pub fn read_in_the_shell(event: &Event) -> Vec<Read> {
    ran::by_this_call(event)
        .iter()
        .flat_map(|ran| Read::by(ran, &in_a_tree_of_ours))
        .collect()
}

impl Read {
    pub fn matched(&self) -> &Path {
        &self.matched
    }

    pub fn of_a_file(file: PathBuf, in_a_tree: InATree<'_>) -> Option<Read> {
        in_a_tree(file).map(Read::of_the_file)
    }

    fn of_the_file(Below { top, place, .. }: Below) -> Read {
        Read {
            top,
            matched: place.clone(),
            place,
        }
    }

    pub fn by(Ran { it, folder }: &Ran, in_a_tree: InATree<'_>) -> Vec<Read> {
        if let Some(entered) = it.ran.changes_directory_to() {
            return Some(entered)
                .filter(|word| *word != THE_FOLDER_BEFORE)
                .and_then(|word| placed(word, folder))
                .and_then(in_a_tree)
                .filter(|there| there.seen_at.is_dir())
                .map(|Below { top, place, .. }| Read {
                    top,
                    matched: any_file_in(&place),
                    place,
                })
                .into_iter()
                .collect();
        }
        let place = |word: &String| placed(word, folder).and_then(in_a_tree);
        let shown = it.ran.reads();
        let searched = it.ran.searches_in();
        let searched = searched
            .iter()
            .filter_map(place)
            .filter(|there| there.seen_at.is_file());
        shown
            .iter()
            .filter_map(place)
            .chain(searched)
            .map(Read::of_the_file)
            .collect()
    }
}

fn called_for_by(read: Read, own: &ForSession) -> Vec<Called> {
    let guides = that_may_apply(own, &read.top, [read.matched.as_path()]);
    let heard = Heard::Read(read);
    those_called_for(guides, |guide| judge(guide, &heard))
}
