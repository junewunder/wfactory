use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::parts::{Kind, Parts};

const LINKS_FOLLOWED: usize = 8;
const FINGERPRINT_BYTES: usize = 8;
const SOURCE: &str = ".rs";
const NO_FILE: &str = "no file";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Fingerprint(String);

impl std::fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Fingerprint {
    pub(crate) fn over(words: impl IntoIterator<Item = impl AsRef<[u8]>>) -> Fingerprint {
        let mut hasher = Sha256::new();
        for word in words {
            let word = word.as_ref();
            hasher.update(word.len().to_le_bytes());
            hasher.update(word);
        }
        Fingerprint(
            hasher.finalize()[..FINGERPRINT_BYTES]
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Blob {
    pub id: String,
    pub is_a_link: bool,
}

pub(super) type Files = BTreeMap<String, Blob>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Piece {
    pub kind: Kind,
    pub fingerprint: Fingerprint,
    pub made_of: BTreeSet<String>,
}

pub(super) type Pieces = BTreeMap<String, Piece>;

pub(super) trait Texts {
    fn text(&self, blob: &str) -> anyhow::Result<String>;
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Named {
    ByItself,
    By { file: String, nth: usize },
}

type Contents = BTreeMap<(String, Named), String>;

fn named_after(path: &str, is_a_piece: impl Fn(&str) -> bool) -> Option<&str> {
    path.ends_with(SOURCE).then_some(())?;
    path.match_indices('/')
        .map(|(at, _)| &path[..at])
        .find(|folder| is_a_piece(&format!("{folder}{SOURCE}")))
}

fn fingerprint(contents: &Contents) -> Fingerprint {
    let words: Vec<String> = contents
        .iter()
        .flat_map(|((path, named), content)| {
            let named = match named {
                Named::ByItself => String::new(),
                Named::By { file, nth } => format!("{nth} {file}"),
            };
            [path.clone(), named, content.clone()]
        })
        .collect();
    Fingerprint::over(words.iter().map(String::as_str))
}

pub(super) struct Reading<'a, T> {
    pub parts: &'a Parts,
    pub texts: &'a T,
}

impl<T: Texts> Reading<'_, T> {
    pub fn name_of(&self, path: &str, files: &Files) -> Option<(String, Kind)> {
        let part = self.parts.of(path)?;
        let is_a_piece = |file: &str| files.contains_key(file) && self.parts.of(file).is_some();
        let holder = named_after(path, is_a_piece).map(|folder| format!("{folder}{SOURCE}"));
        let its_part = holder.as_deref().and_then(|holder| self.parts.of(holder));
        Some((
            holder.unwrap_or_else(|| path.to_owned()),
            its_part.unwrap_or(part).kind,
        ))
    }

    pub fn pieces(&self, files: &Files) -> anyhow::Result<Pieces> {
        let mut found: BTreeMap<String, (Kind, Contents)> = BTreeMap::new();
        for path in files.keys() {
            if let Some((name, kind)) = self.name_of(path, files) {
                let (_, contents) = found.entry(name).or_insert_with(|| (kind, Contents::new()));
                self.add(path, files, contents)?;
            }
        }
        Ok(found
            .into_iter()
            .map(|(name, (kind, contents))| {
                let piece = Piece {
                    kind,
                    fingerprint: fingerprint(&contents),
                    made_of: contents.into_keys().map(|(path, _)| path).collect(),
                };
                (name, piece)
            })
            .collect())
    }

    fn add(&self, path: &str, files: &Files, contents: &mut Contents) -> anyhow::Result<()> {
        let Some((real, blob)) = self.behind_links(path, files, contents)? else {
            return Ok(());
        };
        let part = self.parts.of(path);
        let content = match part.and_then(|part| part.takes_only) {
            Some(words) => {
                Fingerprint::over([words(&self.texts.text(&blob)?).as_str()]).to_string()
            }
            None => blob.clone(),
        };
        contents.insert((real, Named::ByItself), content);
        let Some((kind, brings)) = part.and_then(|part| Some((part.kind, part.brings?))) else {
            return Ok(());
        };
        let mut read = BTreeSet::from([path.to_owned()]);
        let mut may_name_more = vec![(path.to_owned(), blob)];
        for _ in 0..brings.hops {
            for (file, blob) in std::mem::take(&mut may_name_more) {
                let named = self
                    .parts
                    .named_in((kind, brings), (&file, &blob), || self.texts.text(&blob))?;
                for (nth, brought) in named.iter().enumerate() {
                    let Some((real, blob)) = self.behind_links(&brought.path, files, contents)?
                    else {
                        continue;
                    };
                    let words = (brought.words)(&self.texts.text(&blob)?);
                    let words = Fingerprint::over([words.as_str()]);
                    let by = Named::By {
                        file: file.clone(),
                        nth,
                    };
                    contents.insert((real, by), words.to_string());
                    if read.insert(brought.path.clone()) {
                        may_name_more.push((brought.path.clone(), blob));
                    }
                }
            }
        }
        Ok(())
    }

    fn behind_links(
        &self,
        path: &str,
        files: &Files,
        contents: &mut Contents,
    ) -> anyhow::Result<Option<(String, String)>> {
        let mut path = path.to_owned();
        for _ in 0..LINKS_FOLLOWED {
            let Some(blob) = files.get(&path) else {
                contents.insert((path, Named::ByItself), String::from(NO_FILE));
                return Ok(None);
            };
            if !blob.is_a_link {
                return Ok(Some((path, blob.id.clone())));
            }
            let to = instructions::path_from(&path, &self.texts.text(&blob.id)?);
            contents.insert((path, Named::ByItself), blob.id.clone());
            let Some(to) = to else {
                return Ok(None);
            };
            path = to;
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{Blob, Files, Pieces, Reading, Texts};
    use crate::harness::parts::{Kind, Part, Parts};

    const DECLARED: &[Part] = &[Part::of(Kind::Guard, &["guards/**/*.rs"])];

    impl Texts for BTreeMap<&str, &str> {
        fn text(&self, blob: &str) -> anyhow::Result<String> {
            Ok(blob.to_owned())
        }
    }

    fn pieces(written: &[(&str, &str)]) -> Pieces {
        let files: Files = written
            .iter()
            .map(|(path, text)| {
                let to = text.strip_prefix("-> ");
                let blob = Blob {
                    id: to.unwrap_or(text).to_string(),
                    is_a_link: to.is_some(),
                };
                ((*path).to_owned(), blob)
            })
            .collect();
        let reading = Reading {
            parts: &Parts::with(DECLARED).unwrap(),
            texts: &BTreeMap::new(),
        };
        reading.pieces(&files).unwrap()
    }

    fn names_changed(before: &[(&str, &str)], after: &[(&str, &str)]) -> Vec<String> {
        let (before, after) = (pieces(before), pieces(after));
        after
            .iter()
            .filter(|(name, piece)| before[*name].fingerprint != piece.fingerprint)
            .map(|(name, _)| name.clone())
            .collect()
    }

    const FILES: [(&str, &str); 7] = [
        ("CLAUDE.md", "Read @docs/a.md first."),
        ("docs/a.md", "See @b.md and @gone.md"),
        ("docs/b.md", "words"),
        ("docs/c.md", "words"),
        ("guards/one.rs", "a guard"),
        ("guards/one/tests.rs", "its tests"),
        ("sub/AGENTS.md", "-> ../docs/c.md"),
    ];

    fn with(path: &'static str, text: &'static str) -> Vec<(&'static str, &'static str)> {
        let others = FILES.into_iter().filter(|(known, _)| *known != path);
        others.chain([(path, text)]).collect()
    }

    #[test]
    fn a_piece_changes_with_its_own_words_and_those_it_imports_or_links_to() {
        for (path, changes) in [
            ("CLAUDE.md", "CLAUDE.md"),
            ("docs/a.md", "CLAUDE.md"),
            ("docs/b.md", "CLAUDE.md"),
            ("docs/gone.md", "CLAUDE.md"),
            ("docs/c.md", "sub/AGENTS.md"),
            ("guards/one/tests.rs", "guards/one.rs"),
        ] {
            assert_eq!(
                names_changed(&FILES, &with(path, "other")),
                [changes],
                "{path}"
            );
        }
        for elsewhere in ["docs/d.md", "src/one.rs", "README.md"] {
            let after = with(elsewhere, "other");
            assert_eq!(names_changed(&FILES, &after), [""; 0], "{elsewhere}");
        }
    }

    #[test]
    fn a_source_file_and_the_folder_of_its_name_are_one_piece() {
        let names: Vec<String> = pieces(&FILES).into_keys().collect();
        assert_eq!(names, ["CLAUDE.md", "guards/one.rs", "sub/AGENTS.md"]);
    }
}
