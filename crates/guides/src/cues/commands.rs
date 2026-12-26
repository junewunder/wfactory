use std::path::{Path, PathBuf};

use wf::hook::Event;
use wf::report::shell::everything_ran_from;
use wf::report::shell::git::GitWords;

use super::ran::{
    self, Below, FILLED_IN_BY_THE_SHELL, Ran, any_file_in, in_a_tree_of_ours, placed,
};
use super::{By, Called, Distance, Kind, Told, that_may_apply};
use crate::guide::Guide;
use crate::personal::ForSession;

pub const KIND: Kind = Kind {
    key: "commands",
    fault,
    may_call: |event| !called_for(event).is_empty(),
    called_for: |event| Ok(called_for(event)),
};

const GIT: &str = "git";

pub fn words_of(written: &str) -> Vec<&str> {
    written.split_whitespace().collect()
}

fn fault(written: &str) -> Option<String> {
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

fn called_for(event: &Event) -> Vec<Called> {
    let own = ForSession::at(event.step);
    ran::by_this_call(event)
        .iter()
        .flat_map(|ran| called_for_by(ran, &own))
        .collect()
}

fn called_for_by(ran: &Ran, own: &ForSession) -> Vec<Called> {
    let started = Started::by(ran);
    let folder = in_a_tree_of_ours(started.folder.clone());
    let files = started
        .files
        .iter()
        .filter_map(|(file, _)| in_a_tree_of_ours(file.clone()));
    let mut called: Vec<Called> = Vec::new();
    let places = folder
        .into_iter()
        .map(|Below { tree, place }| (tree, any_file_in(&place)))
        .chain(files.map(|Below { tree, place }| (tree, place)));
    for (tree, place) in places {
        for guide in that_may_apply(own, &tree, [place.as_path()]) {
            let stands_in = tree.folder().join(guide.folder());
            let calls = |written: &&String| started.is_what_is_meant_by(written, &stands_in);
            let Some(command) = guide.called_for_by(KIND.key).iter().find(calls).cloned() else {
                continue;
            };
            called.push(Called {
                guide,
                by: By::Command(command),
                distance: Distance::default(),
                told: Told::ClosestFirst,
            });
        }
    }
    called
}

struct Started<'r> {
    program: &'r str,
    args: &'r [String],
    folder: PathBuf,
    files: Vec<(PathBuf, &'r [String])>,
}

impl<'r> Started<'r> {
    fn by(Ran { it, folder }: &'r Ran) -> Started<'r> {
        let ran = &it.ran;
        let mut started = Started {
            program: &ran.program,
            args: &ran.args,
            folder: folder.clone(),
            files: Vec::new(),
        };
        if ran.program == GIT {
            let before = GitWords::of(&ran.args).before;
            started.args = &ran.args[before.len()..];
            let mut words = before.iter();
            while let Some(word) = words.next() {
                if word == "-C"
                    && let Some(there) = words.next().and_then(|to| placed(to, &started.folder))
                {
                    started.folder = there;
                }
            }
        }
        let typed = it.program_as_typed.as_str();
        let itself = typed.contains('/').then_some((typed, ran.args.as_slice()));
        started.files = itself
            .into_iter()
            .chain(ran.file_given_to_a_shell_and_its_args())
            .filter_map(|(file, args)| Some((real(placed(file, folder)?), args)))
            .collect();
        started
    }

    fn is_what_is_meant_by(&self, written: &str, guides_stand_in: &Path) -> bool {
        let words = words_of(written);
        let Some((program, first)) = words.split_first() else {
            return false;
        };
        if program.contains('/') {
            let meant = placed(program, guides_stand_in).map(real);
            return self
                .files
                .iter()
                .any(|(file, args)| Some(file) == meant.as_ref() && begin_with(args, first));
        }
        *program == self.program
            && begin_with(self.args, first)
            && real(self.folder.clone()).starts_with(guides_stand_in)
    }
}

fn real(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap_or(path)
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
