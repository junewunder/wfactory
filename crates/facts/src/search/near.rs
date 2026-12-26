use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use secrets::Secrets;
use wf::first_look::WorkTree;

pub struct Near {
    root: PathBuf,
    of_root: Secrets,
    of_trees: BTreeMap<PathBuf, Secrets>,
}

pub struct Text {
    secrets: Secrets,
    trees: Vec<PathBuf>,
}

fn top_around(folder: &Path) -> PathBuf {
    WorkTree::around(folder)
        .map_or_else(|| folder.to_path_buf(), |tree| tree.folder().to_path_buf())
}

impl Near {
    pub fn to(root: &Path) -> Near {
        Near {
            root: top_around(root),
            of_root: lane::secrets_near([root]),
            of_trees: BTreeMap::new(),
        }
    }

    pub fn hide(&self, text: &str) -> String {
        self.of_root.hide(text)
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
            trees.push(match folder.is_dir() {
                true => top,
                false => folder.clone(),
            });
        }
        trees.sort_by_key(|tree| std::cmp::Reverse(tree.components().count()));
        Text { secrets, trees }
    }
}

impl Text {
    pub fn hide(&self, text: &str) -> String {
        self.secrets.hide(text)
    }

    pub fn name_of(&self, file: &Path) -> String {
        let real = file
            .parent()
            .zip(file.file_name())
            .and_then(|(folder, name)| Some(folder.canonicalize().ok()?.join(name)))
            .unwrap_or_else(|| file.to_path_buf());
        let below = self
            .trees
            .iter()
            .find_map(|tree| real.strip_prefix(tree).ok())
            .unwrap_or(&real);
        self.hide(&below.to_string_lossy())
    }
}
