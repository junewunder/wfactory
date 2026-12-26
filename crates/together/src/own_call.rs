use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use wf::first_look::work_tree_holding;
use wf::hook::{Ended, Event, Moment};

use crate::may_change_files;
use crate::on_disk::{changed_at, look_at};
use crate::whose::How;

#[derive(Debug, Clone)]
pub struct Began {
    pub at: i64,
    pub work_tree: PathBuf,
    pub log_bytes: usize,
}

pub struct OwnCall {
    edited: Option<BTreeSet<PathBuf>>,
    began: Option<Began>,
}

fn resolved(file: PathBuf) -> PathBuf {
    if let Ok(resolved) = file.canonicalize() {
        return resolved;
    }
    match (file.parent().map(Path::canonicalize), file.file_name()) {
        (Some(Ok(folder)), Some(name)) => folder.join(name),
        _ => file,
    }
}

impl Began {
    pub fn log_bytes_for(&self, file: &Path) -> Option<usize> {
        let (tree, _) = work_tree_holding(file)?;
        (tree.folder() == self.work_tree).then_some(self.log_bytes)
    }
}

impl OwnCall {
    pub fn of(event: &Event, began: Option<Began>) -> Option<OwnCall> {
        let Moment::AfterTool { call, ended } = &event.moment else {
            return None;
        };
        if !may_change_files(event.app, call) {
            return None;
        }
        let named = event.app.edited_files(call);
        let edited = (!named.is_empty()).then(|| match ended {
            Ended::Failed(_) => BTreeSet::new(),
            Ended::Answered(_) => named
                .into_iter()
                .map(|file| resolved(event.folder.join(file)))
                .collect(),
        });
        Some(OwnCall { edited, began })
    }

    pub fn could_have_changed(&self, file: &Path, at: i64) -> Option<How> {
        let began_later = self.began.as_ref().is_some_and(|began| at < began.at);
        match &self.edited {
            _ if began_later => None,
            Some(edited) => edited.contains(file).then_some(How::ByEditingIt),
            None if self.began.is_none() => Some(How::InDoubt),
            None => Some(How::ByACallThatRan),
        }
    }

    pub fn edited(&self) -> impl Iterator<Item = &PathBuf> {
        self.edited.iter().flatten().filter(|file| {
            look_at(file).ok().flatten().is_some_and(|there| {
                self.could_have_changed(file, changed_at(&there)) == Some(How::ByEditingIt)
            })
        })
    }

    pub fn began_before_a_change_of(&self, file: &Path) -> Option<&Began> {
        let there = look_at(file).ok().flatten()?;
        self.began
            .as_ref()
            .filter(|began| changed_at(&there) >= began.at)
    }
}
