use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::check_answer::CheckAnswer;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CheckInTree {
    pub check: String,
    pub tree: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
enum WithNoDirectory {
    #[default]
    NotAnsweredYet,
    NamesNoTree,
    IsAbout(PathBuf),
}

#[derive(Debug, Clone)]
pub struct UnfinishedChecks<Run> {
    with_no_directory: WithNoDirectory,
    pub runs: BTreeMap<CheckInTree, Run>,
}

impl<Run> Default for UnfinishedChecks<Run> {
    fn default() -> UnfinishedChecks<Run> {
        UnfinishedChecks {
            with_no_directory: WithNoDirectory::default(),
            runs: BTreeMap::new(),
        }
    }
}

impl<Run> UnfinishedChecks<Run> {
    pub fn tree_answered_about(&mut self, directory: Option<&Path>, said: &str) -> Option<PathBuf> {
        let told = CheckAnswer::tree_in_words(said).map(Path::to_path_buf);
        if told.is_none() && CheckAnswer::in_words(said).is_none() {
            return self.tree_asked_about(directory);
        }
        if directory.is_none() {
            self.heard_with_no_directory(told.clone());
        }
        told
    }

    pub fn tree_asked_about(&self, directory: Option<&Path>) -> Option<PathBuf> {
        match (&self.with_no_directory, directory) {
            (WithNoDirectory::IsAbout(checkout), Some(directory)) => Some(checkout.join(directory)),
            (_, Some(directory)) => Some(directory.to_path_buf()),
            (WithNoDirectory::IsAbout(checkout), None) => Some(checkout.clone()),
            (WithNoDirectory::NotAnsweredYet | WithNoDirectory::NamesNoTree, None) => None,
        }
    }

    fn heard_with_no_directory(&mut self, told: Option<PathBuf>) {
        let is_the_first = matches!(self.with_no_directory, WithNoDirectory::NotAnsweredYet);
        self.with_no_directory = match told {
            Some(tree) => WithNoDirectory::IsAbout(tree),
            None => WithNoDirectory::NamesNoTree,
        };
        if is_the_first && let WithNoDirectory::IsAbout(checkout) = &self.with_no_directory {
            let asked_with_none: Vec<(CheckInTree, Run)> = self
                .runs
                .extract_if(.., |of, _| of.tree.is_none())
                .collect();
            for (of, run) in asked_with_none {
                let tree = Some(checkout.clone());
                self.runs.entry(CheckInTree { tree, ..of }).or_insert(run);
            }
        }
    }
}
