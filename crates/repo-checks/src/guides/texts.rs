use std::collections::BTreeSet;

use instructions::{Passage, files_linked_in, imported_by, passages};

use crate::files::Files;
use crate::{NotRead, paths};

const GUIDES: [&str; 4] = ["agents.md", "claude.md", "contributing.md", "readme.md"];
const HOLD_GUIDES_FOR_THE_FOLDER_ABOVE: [&str; 3] = [".github", "docs", ".claude"];
const MARKDOWN: [&str; 2] = [".md", ".markdown"];

pub struct Guide {
    pub file: String,
    pub directory: String,
    pub passages: Vec<Passage>,
}

#[derive(Default)]
pub struct Texts {
    pub guides: Vec<Guide>,
    pub not_read: Vec<NotRead>,
    seen: BTreeSet<String>,
}

pub fn read(files: &Files) -> Texts {
    let mut named: Vec<(usize, &str, usize, &str)> = files
        .names()
        .filter_map(|file| {
            let name = paths::file_name(file).to_lowercase();
            let rank = GUIDES.iter().position(|guide| *guide == name)?;
            let directory = about(file);
            let depth = paths::upward(directory).count();
            Some((depth, directory, rank, file))
        })
        .collect();
    named.sort_unstable();
    let mut texts = Texts::default();
    let mut linked: Vec<(String, &str)> = Vec::new();
    for (_, directory, _, file) in named {
        let Some(text) = texts.read(files, file, directory) else {
            continue;
        };
        let links = files_linked_in(&text).into_iter().filter_map(|to| {
            let from = if to.starts_with('/') {
                paths::TOP
            } else {
                paths::parent(file)
            };
            paths::joined(from, to.trim_start_matches('/'))
        });
        let is_a_guide_here = |to: &String| {
            let name = to.to_lowercase();
            MARKDOWN.iter().any(|ending| name.ends_with(ending))
                && files.names().any(|own| own == to)
        };
        linked.extend(
            links
                .chain(imported_by(file, &text))
                .filter(is_a_guide_here)
                .map(|to| (to, directory)),
        );
    }
    for (file, directory) in linked {
        texts.read(files, &file, directory);
    }
    texts
        .guides
        .sort_by_key(|guide| paths::upward(&guide.directory).count());
    texts
}

fn about(file: &str) -> &str {
    let folder = paths::parent(file);
    if HOLD_GUIDES_FOR_THE_FOLDER_ABOVE.contains(&paths::file_name(folder)) {
        paths::parent(folder)
    } else {
        folder
    }
}

impl Texts {
    fn read(&mut self, files: &Files, file: &str, directory: &str) -> Option<String> {
        let real = files.real(file).unwrap_or_else(|| file.to_owned());
        if !self.seen.insert(real) {
            return None;
        }
        match files.text(file) {
            Ok(text) => {
                let text = text?;
                self.guides.push(Guide {
                    file: file.to_owned(),
                    directory: directory.to_owned(),
                    passages: passages(&text),
                });
                Some(text)
            }
            Err(error) => {
                self.not_read.push(NotRead {
                    file: file.to_owned(),
                    error,
                });
                None
            }
        }
    }
}
