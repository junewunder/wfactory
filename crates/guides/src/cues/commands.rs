use std::path::{Path, PathBuf};

use wf::hook::Event;
use wf::report::shell::everything_ran_from;
use wf::report::shell::git::GitWords;

use super::ran::{
    self, Below, FILLED_IN_BY_THE_SHELL, InATree, Ran, any_file_in, in_a_tree_of_ours, placed,
};
use super::{By, Called, Distance, Heard, Judged, Kind, that_may_apply, those_called_for};
use crate::guide::Guide;
use crate::personal::ForSession;

pub const KIND: Kind = Kind {
    key: "commands",
    fault,
    may_call: |event| !called_for(event).is_empty(),
    called_for: |event| Ok(called_for(event)),
    reaches_a_lane: true,
    is_called_for_by_edits: false,
    is_called_for_by_commands_of_a_lane: true,
    judge,
};

const GIT: &str = "git";

pub fn words_of(written: &str) -> Vec<&str> {
    written.split_whitespace().collect()
}

pub fn fault(written: &str) -> Option<String> {
    let ran = everything_ran_from(written, Path::new("/"));
    let is_filled_in = written.contains(FILLED_IN_BY_THE_SHELL);
    let is_read_as_written = !is_filled_in
        && matches!(ran.as_slice(), [only] if {
            let read = std::iter::once(&only.program_as_typed).chain(&only.ran.args);
            read.eq(words_of(written))
        });
    (!is_read_as_written).then(|| {
        format!(
            "{written:?} is not one program with its first arguments: write it with no quotes, variables, wrapper such as sudo, or second command, such as git worktree add"
        )
    })
}

fn judge(guide: &Guide, heard: &Heard) -> Judged {
    let commands = guide.called_for_by(KIND.key);
    let Heard::Command { text, started, .. } = heard else {
        return Judged::HasNoSuchCue;
    };
    if commands.is_empty() {
        return Judged::HasNoSuchCue;
    }
    let called_with = started.iter().find_map(|started| {
        let mut places = started.places.iter();
        places.find_map(|place| started.calls_with(guide, place))
    });
    match called_with {
        Some(by) => by_a_command(by),
        None => Judged::DoesNot(format!(
            "{text:?} runs none of its commands in {}: {}",
            match guide.folder() {
                top if top == Path::new("") => String::from("this checkout"),
                folder => folder.display().to_string(),
            },
            commands.join(", ")
        )),
    }
}

fn by_a_command(by: By) -> Judged {
    Judged::Calls {
        by,
        distance: Distance::default(),
    }
}

fn called_for(event: &Event) -> Vec<Called> {
    called_for_by_all(event, &started_by(event))
}

pub fn called_for_before_it_runs(event: &Event) -> Vec<Called> {
    called_for_by_all(event, &started(&ran::by_the_call_to_come(event)))
}

fn called_for_by_all(event: &Event, started: &[Started]) -> Vec<Called> {
    let own = ForSession::at(event.step);
    started
        .iter()
        .flat_map(|started| called_for_by(started, &own))
        .collect()
}

pub fn started_by(event: &Event) -> Vec<Started> {
    started(&ran::by_this_call(event))
}

fn started(ran: &[Ran]) -> Vec<Started> {
    ran.iter()
        .map(|ran| Started::by(ran, &in_a_tree_of_ours))
        .collect()
}

fn called_for_by(started: &Started, own: &ForSession) -> Vec<Called> {
    let mut called = Vec::new();
    for place in &started.places {
        let guides = that_may_apply(own, &place.top, [place.place.as_path()]);
        called.extend(those_called_for(guides, |guide| {
            started
                .calls_with(guide, place)
                .map_or(Judged::HasNoSuchCue, by_a_command)
        }));
    }
    called
}

pub struct Started {
    program: String,
    args: Vec<String>,
    folder: PathBuf,
    files: Vec<(PathBuf, Vec<String>)>,
    places: Vec<Below>,
}

impl Started {
    pub fn by(Ran { it, folder }: &Ran, in_a_tree: InATree<'_>) -> Started {
        let ran = &it.ran;
        let mut args = ran.args.as_slice();
        let mut started_in = folder.clone();
        if ran.program == GIT {
            let before = GitWords::of(&ran.args).before;
            args = &ran.args[before.len()..];
            let mut words = before.iter();
            while let Some(word) = words.next() {
                if word == "-C"
                    && let Some(there) = words.next().and_then(|to| placed(to, &started_in))
                {
                    started_in = there;
                }
            }
        }
        let typed = it.program_as_typed.as_str();
        let itself = typed.contains('/').then_some((typed, ran.args.as_slice()));
        let files: Vec<(PathBuf, Vec<String>)> = itself
            .into_iter()
            .chain(ran.file_given_to_a_shell_and_its_args())
            .filter_map(|(file, args)| {
                Some((
                    os::where_it_is_or_would_be(&placed(file, folder)?),
                    args.to_vec(),
                ))
            })
            .collect();
        let of_the_folder = in_a_tree(started_in.clone()).map(|below| Below {
            place: any_file_in(&below.place),
            ..below
        });
        let of_the_files = files.iter().filter_map(|(file, _)| in_a_tree(file.clone()));
        Started {
            program: ran.program.clone(),
            args: args.to_vec(),
            folder: os::where_it_is_or_would_be(&started_in),
            places: of_the_folder.into_iter().chain(of_the_files).collect(),
            files,
        }
    }

    fn calls_with(&self, guide: &Guide, place: &Below) -> Option<By> {
        let mut commands = guide.called_for_by(KIND.key).iter();
        commands
            .find(|written| self.runs(written, guide.folder(), place))
            .map(|written| By::Command(written.clone()))
    }

    fn runs(&self, written: &str, guides_folder: &Path, place: &Below) -> bool {
        place.place.starts_with(guides_folder)
            && self.is_what_is_meant_by(written, &place.top.join(guides_folder))
    }

    pub fn runs_for(&self, guide: &Guide, written: &str) -> bool {
        let mut places = self.places.iter();
        places.any(|place| self.runs(written, guide.folder(), place))
    }

    fn is_what_is_meant_by(&self, written: &str, guides_stand_in: &Path) -> bool {
        let words = words_of(written);
        let Some((program, first)) = words.split_first() else {
            return false;
        };
        if program.contains('/') {
            let meant =
                placed(program, guides_stand_in).map(|meant| os::where_it_is_or_would_be(&meant));
            return self
                .files
                .iter()
                .any(|(file, args)| Some(file) == meant.as_ref() && begin_with(args, first));
        }
        *program == self.program
            && begin_with(&self.args, first)
            && self.folder.starts_with(guides_stand_in)
    }
}

fn begin_with(args: &[String], first: &[&str]) -> bool {
    args.get(..first.len()).is_some_and(|args| args == first)
}

pub fn share_a_command(one: &Guide, other: &Guide) -> bool {
    let of = |guide: &Guide| guide.called_for_by(KIND.key).to_vec();
    of(one).iter().any(|one| {
        of(other).iter().any(|other| {
            let (one, other) = (words_of(one), words_of(other));
            one.starts_with(&other) || other.starts_with(&one)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::fault;

    #[test]
    fn a_cue_is_one_program_with_its_first_arguments_as_the_shell_reads_them() {
        for written in [
            "git worktree add",
            "make",
            "./release.sh --all",
            "npm run x",
        ] {
            assert_eq!(fault(written), None, "{written}");
        }
        for written in [
            "",
            " ",
            "cd a && make",
            "git commit -m 'a b'",
            "sudo make",
            "make $what",
            "A=b make",
            "make | tee log",
        ] {
            assert!(fault(written).is_some(), "{written}");
        }
    }
}
