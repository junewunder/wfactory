use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use secrets::Secrets;
use wf::first_look::WorkTree;
use wf::guard::CheckoutsThen;

pub struct Near {
    root: PathBuf,
    of_root: Secrets,
    of_trees: BTreeMap<PathBuf, Secrets>,
    recorded: CheckoutsThen,
}

pub struct Text {
    secrets: Secrets,
    trees: Vec<PathBuf>,
}

fn resolved(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|there| {
            let below = path.strip_prefix(there).ok()?;
            Some(there.canonicalize().ok()?.join(below))
        })
        .unwrap_or_else(|| path.to_path_buf())
}

fn depth(folder: &Path) -> usize {
    folder.components().count()
}

fn existing_top_around(folder: &Path) -> Option<PathBuf> {
    WorkTree::around(folder).map(|tree| tree.folder().to_path_buf())
}

fn top_around(folder: &Path) -> PathBuf {
    existing_top_around(folder).unwrap_or_else(|| resolved(folder))
}

impl Near {
    pub fn to(root: &Path, recorded: CheckoutsThen) -> Near {
        Near {
            root: top_around(root),
            of_root: lane::secrets_near([root]),
            of_trees: BTreeMap::new(),
            recorded,
        }
    }

    pub fn hide(&self, text: &str) -> String {
        self.of_root.hide(text)
    }

    fn top_then_around(&self, left: &Path, folders: &BTreeSet<PathBuf>) -> PathBuf {
        let real = resolved(left);
        let recorded = [left, real.as_path()]
            .into_iter()
            .filter_map(|folder| self.recorded.around(folder))
            .map(resolved);
        let outermost = || {
            folders
                .iter()
                .map(|folder| resolved(folder))
                .filter(|folder| real.starts_with(folder))
                .min_by_key(|folder| depth(folder))
        };
        recorded
            .chain(existing_top_around(left))
            .max_by_key(|top| depth(top))
            .or_else(outermost)
            .unwrap_or(real)
    }

    pub fn text_of(&mut self, folders: &BTreeSet<PathBuf>) -> Text {
        let mut secrets = self.of_root.clone();
        let mut trees = vec![self.root.clone()];
        for folder in folders {
            let top = top_around(folder);
            if top != self.root {
                let of_tree = self
                    .of_trees
                    .entry(top.clone())
                    .or_insert_with(|| lane::secrets_near([top.as_path()]));
                secrets = secrets.and(of_tree);
            }
            let still_there = existing_top_around(folder).filter(|_| folder.is_dir());
            trees.push(still_there.unwrap_or_else(|| self.top_then_around(folder, folders)));
        }
        trees.sort_by_key(|tree| std::cmp::Reverse(depth(tree)));
        Text { secrets, trees }
    }
}

impl Text {
    pub fn hide(&self, text: &str) -> String {
        self.secrets.hide(text)
    }

    pub fn name_of(&self, file: &Path) -> String {
        let real = file.parent().zip(file.file_name()).map_or_else(
            || file.to_path_buf(),
            |(folder, name)| resolved(folder).join(name),
        );
        let below = self
            .trees
            .iter()
            .find_map(|tree| real.strip_prefix(tree).ok())
            .unwrap_or(&real);
        self.hide(&below.to_string_lossy())
    }
}
