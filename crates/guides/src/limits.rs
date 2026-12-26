use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::cues::paths;
use crate::document::{without_its_anchor, words};
use crate::guide::Guide;

const CHARACTERS_AT_ONCE: usize = 9_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub words_at_once: usize,
    pub words_in_a_conversation: usize,
}

impl Limits {
    pub const USUAL: Limits = Limits {
        words_at_once: 400,
        words_in_a_conversation: 1_500,
    };

    pub(crate) fn room_for<'g>(
        self,
        guides: impl IntoIterator<Item = &'g Guide>,
        words_before: usize,
    ) -> Room {
        let to_name_them_all: usize = guides
            .into_iter()
            .map(|guide| named(guide).chars().count() + guide.introduction().len())
            .sum();
        Room {
            words: self
                .words_in_a_conversation
                .saturating_sub(words_before)
                .min(self.words_at_once),
            characters: CHARACTERS_AT_ONCE.saturating_sub(to_name_them_all),
        }
    }

    fn fit_all(self, guides: &[&Guide]) -> bool {
        let mut room = self.room_for(guides.iter().copied(), 0);
        guides.iter().all(|guide| room.takes(&guide.body))
    }
}

pub(crate) struct Room {
    words: usize,
    characters: usize,
}

impl Room {
    pub fn takes(&mut self, body: &str) -> bool {
        let left = self
            .words
            .checked_sub(words(body))
            .zip(self.characters.checked_sub(body.chars().count()));
        if let Some((words, characters)) = left {
            *self = Room { words, characters };
        }
        left.is_some()
    }
}

pub(crate) fn named(guide: &Guide) -> String {
    let whose = if guide.keeper().is_a_person() {
        ", a preference of the person who opened this session,"
    } else {
        ""
    };
    format!(
        "Read {}{whose} if this applies, since there is no room for it here: {}",
        place_of(guide),
        guide.cue
    )
}

fn place_of(guide: &Guide) -> String {
    let file = guide.file().display();
    match &guide.from {
        Some(from) => format!("{} (named by {file})", guide.folder().join(from).display()),
        None => file.to_string(),
    }
}

pub(crate) fn file_to_read(guide: &Guide) -> PathBuf {
    match guide.from.as_deref().map(without_its_anchor) {
        Some(document) => guide.folder().join(document),
        None => guide.file().to_path_buf(),
    }
}

pub(crate) fn never_given_together(
    guides: &[Guide],
    files: &[PathBuf],
    limits: Limits,
) -> Vec<String> {
    let about: Vec<_> = guides.iter().map(paths::what_it_is_about).collect();
    let mut crowds: BTreeMap<BTreeSet<usize>, &Path> = BTreeMap::new();
    for file in files {
        let apply = (0..guides.len()).filter(|index| about[*index](file));
        crowds.entry(apply.collect()).or_insert(file);
    }
    let guides_of = |crowd: &BTreeSet<usize>| -> Vec<&Guide> {
        crowd.iter().map(|index| &guides[*index]).collect()
    };
    crowds.retain(|crowd, _| !limits.fit_all(&guides_of(crowd)));
    crowds
        .iter()
        .filter(|(crowd, _)| {
            !crowds
                .keys()
                .any(|other| other != *crowd && crowd.is_subset(other))
        })
        .map(|(crowd, file)| in_words(&guides_of(crowd), file, limits))
        .collect()
}

fn in_words(guides: &[&Guide], file: &Path, limits: Limits) -> String {
    let places: Vec<String> = guides.iter().map(|guide| place_of(guide)).collect();
    let count: usize = guides.iter().map(|guide| words(&guide.body)).sum();
    let characters: usize = guides.iter().map(|guide| guide.body.chars().count()).sum();
    format!(
        "too much for one moment: an edit of {} calls for {}, {count} words and {characters} characters in all, and at most {} words and {CHARACTERS_AT_ONCE} characters are given at once, so a session gets those that fit, the closest first, and only the names of the others: shorten them, or narrow their paths",
        file.display(),
        places.join(", "),
        limits.words_at_once,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guide::Keeper;

    fn guide(name: &str, paths: &str, body: &str) -> Guide {
        let text = format!("+++\ncue = \"When.\"\npaths = [\"{paths}\"]\n+++\n{body}\n");
        Guide::read(Path::new(&format!("guides/{name}.md")), &text).unwrap()
    }

    #[test]
    fn a_body_fits_only_whole_within_the_moment_and_the_conversation() {
        let limits = Limits {
            words_at_once: 4,
            words_in_a_conversation: 10,
        };
        let mut room = limits.room_for([], 0);
        assert!(room.takes("one two three"));
        assert!(!room.takes("four five"));
        assert!(room.takes("four"));
        assert!(!room.takes("five"));
        assert!(limits.room_for([], 8).takes("one two"));
        assert!(!limits.room_for([], 8).takes("one two three"));
        assert!(!limits.room_for([], 11).takes("one"));
    }

    #[test]
    fn the_file_to_read_is_the_document_a_guide_names_without_its_heading() {
        let text = "+++\ncue = \"When.\"\npaths = [\"src/**\"]\nfrom = \"docs/a.md#limits\"\n+++\n";
        let of_a_document =
            Guide::every_in(Path::new("web/guides/a.md"), text, Keeper::Repo, |_| {
                Ok(String::from("# Limits\n\nFew."))
            });
        assert_eq!(
            file_to_read(&of_a_document.guides[0]),
            Path::new("web/docs/a.md")
        );
        assert_eq!(
            file_to_read(&guide("b", "src/**", "Mind.")),
            Path::new("guides/b.md")
        );
    }

    #[test]
    fn long_words_leave_no_room_for_a_text_the_app_would_put_in_a_file() {
        let long = |name| guide(name, "**", &vec!["x".repeat(100); 50].join(" "));
        let guides = [long("a"), long("b")];
        let mut room = Limits::USUAL.room_for(&guides, 0);
        assert!(room.takes(&guides[0].body));
        assert!(!room.takes(&guides[1].body));
    }

    #[test]
    fn only_the_largest_set_of_guides_that_share_a_file_and_do_not_fit_is_told() {
        let body = ["word"; 180].join(" ");
        let guides = [
            guide("a", "src/**", &body),
            guide("b", "src/**", &body),
            guide("c", "src/deep/**", &body),
            guide("d", "src/deep/x.rs", &body),
            guide("e", "docs/**", &body),
        ];
        let files = ["docs/x.md", "src/deep/x.rs", "src/deep/y.rs", "src/x.rs"].map(PathBuf::from);
        let told = never_given_together(&guides, &files, Limits::USUAL);
        let [told] = &told[..] else {
            panic!("{told:?}");
        };
        for part in [
            "an edit of src/deep/x.rs calls for guides/a.md, guides/b.md, guides/c.md, guides/d.md",
            "720 words",
            "at most 400 words",
        ] {
            assert!(told.contains(part), "{part}: {told}");
        }
        assert!(never_given_together(&guides[..2], &files, Limits::USUAL).is_empty());
    }
}
