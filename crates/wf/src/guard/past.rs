use std::cell::OnceCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::{Asked, Edited, Guard, unless_it_panics};
use crate::hook::Event;
use crate::report::shell::normal;

const WORKTREES_OF_CLAUDE_CODE: &str = ".claude/worktrees";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InThePast {
    LetsItThrough,
    Stops,
    DependsOnTheStateThen,
    DependsOnWhichFoldersWereCheckouts,
}

#[derive(Debug, Clone, Default)]
pub struct CheckoutsThen {
    recorded: HashSet<PathBuf>,
    folders_ever_committed: HashSet<PathBuf>,
}

impl CheckoutsThen {
    pub fn new(
        recorded: impl IntoIterator<Item = PathBuf>,
        files_ever_committed: impl IntoIterator<Item = PathBuf>,
    ) -> CheckoutsThen {
        let mut folders_ever_committed = HashSet::new();
        for file in files_ever_committed {
            for folder in file.ancestors().skip(1) {
                if !folders_ever_committed.insert(folder.to_path_buf()) {
                    break;
                }
            }
        }
        CheckoutsThen {
            recorded: recorded.into_iter().collect(),
            folders_ever_committed,
        }
    }

    pub fn around<'p>(&self, path: &'p Path) -> Option<&'p Path> {
        path.ancestors().find(|folder| {
            self.recorded.contains(*folder)
                || lane::state_dir_of(folder).is_some()
                || folder
                    .parent()
                    .is_some_and(|parent| parent.ends_with(WORKTREES_OF_CLAUDE_CODE))
        })
    }

    fn around_file<'p>(&self, file: &'p Path) -> Option<&'p Path> {
        self.around(file.parent()?)
    }

    fn others_possible<'p>(&self, file: &'p Path) -> impl Iterator<Item = &'p Path> {
        let known = self.around_file(file);
        file.ancestors()
            .skip(1)
            .take_while(move |folder| Some(*folder) != known)
            .filter(move |folder| {
                !known
                    .and_then(|known| folder.strip_prefix(known).ok())
                    .is_some_and(|inside| self.folders_ever_committed.contains(inside))
            })
    }
}

impl<'a> Asked<'a> {
    fn in_the_past(event: &'a Event, checkouts: &'a CheckoutsThen) -> Option<Asked<'a>> {
        Asked::of(event, None).map(|asked| Asked {
            checkouts_then: Some(checkouts),
            ..asked
        })
    }

    fn had_there_been_a_checkout_at(
        &self,
        top: &Path,
        checkouts: &'a CheckoutsThen,
    ) -> Option<Asked<'a>> {
        let seen_from_there = |files: &[Edited]| -> Vec<Edited> {
            let from_there = |edited: &Edited| {
                let file = &edited.file;
                if checkouts.others_possible(file).any(|other| other == top) {
                    Edited {
                        is_only_removed: edited.is_only_removed,
                        ..Edited::inside(top, file.clone())
                    }
                } else {
                    edited.clone()
                }
            };
            files.iter().map(from_there).collect()
        };
        let edits = seen_from_there(self.edits());
        let written = seen_from_there(self.written());
        Asked::in_the_past(self.event, checkouts).map(|asked| Asked {
            edits: OnceCell::from(edits),
            written: OnceCell::from(written),
            ..asked
        })
    }
}

impl Edited {
    fn inside(top: &Path, file: PathBuf) -> Edited {
        Edited {
            in_checkout: file.strip_prefix(top).ok().map(Path::to_path_buf),
            named: file.clone(),
            file,
            is_only_removed: false,
        }
    }

    pub(super) fn in_the_past(named: &Path, folder: &Path, checkouts: &CheckoutsThen) -> Edited {
        let file = normal(&folder.join(named));
        let top = checkouts.around_file(&file).unwrap_or(folder).to_path_buf();
        Edited::inside(&top, file)
    }
}

impl Guard {
    pub fn on_a_past_call(
        &self,
        event: &Event,
        checkouts: &CheckoutsThen,
    ) -> anyhow::Result<InThePast> {
        unless_it_panics(|| {
            let Some(asked) = Asked::in_the_past(event, checkouts) else {
                return Ok(InThePast::LetsItThrough);
            };
            if self.stops.matches(&asked)? {
                return Ok(match self.looks_again {
                    None => InThePast::Stops,
                    Some(_) => InThePast::DependsOnTheStateThen,
                });
            }
            let others_possible: HashSet<&Path> = asked
                .written_files()
                .into_iter()
                .flat_map(|file| checkouts.others_possible(file))
                .collect();
            for top in others_possible {
                if let Some(asked) = asked.had_there_been_a_checkout_at(top, checkouts)
                    && self.stops.matches(&asked)?
                {
                    return Ok(InThePast::DependsOnWhichFoldersWereCheckouts);
                }
            }
            Ok(InThePast::LetsItThrough)
        })
    }
}
