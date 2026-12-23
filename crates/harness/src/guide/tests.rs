#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::path::Path;

use super::*;
use crate::intake::tests::{from_raw, raw_answer};

pub fn all_called_for() -> Vec<CalledFor> {
    GUIDES
        .iter()
        .map(|guide| CalledFor {
            guide,
            file: serde_json::from_value(wf::json!({"name": guide.file_name(), "bytes": 9}))
                .unwrap(),
        })
        .collect()
}

pub fn names() -> impl Iterator<Item = &'static str> {
    GUIDES.iter().map(|guide| guide.name)
}

impl Guides {
    pub fn of(guides: &'static [Guide], moment: Moment) -> Guides {
        Guides(
            guides
                .iter()
                .map(|guide| Placed { guide, moment })
                .collect(),
        )
    }

    pub fn names(&self) -> impl Iterator<Item = &'static str> {
        self.0.iter().map(|placed| placed.guide.name)
    }

    pub fn take_away(&mut self, name: &str) {
        self.0.retain(|placed| placed.guide.name != name);
    }
}

fn stated() -> Guide {
    Guide {
        name: "greet",
        cue: "This may greet.",
        words: &["greeting card"],
        paths: &["greetings/"],
        body: "Greet the reader.",
    }
}

#[test]
fn each_guide_has_a_name_of_its_own_and_is_about_paths_that_exist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let names: BTreeSet<&str> = GUIDES.iter().map(|guide| guide.name).collect();
    assert_eq!(names.len(), GUIDES.len(), "Give each guide its own name");
    for guide in GUIDES {
        for path in guide.paths {
            assert!(
                root.join(path).exists(),
                "{} is about {path}, which is gone: name where its subject lives now",
                guide.name
            );
        }
    }
}

#[test]
fn a_guide_with_a_part_missing_or_a_body_over_200_words_is_not_stated() {
    let longest: &'static str = vec!["word"; BODY_MAX_WORDS].join(" \n").leak();
    let too_long: &'static str = format!("{longest} word").leak();
    assert!(all_stated(&[
        stated(),
        Guide {
            body: longest,
            ..stated()
        }
    ]));
    for (what, guide) in [
        (
            "no name",
            Guide {
                name: "",
                ..stated()
            },
        ),
        (
            "a path as name",
            Guide {
                name: "../greet",
                ..stated()
            },
        ),
        (
            "no cue",
            Guide {
                cue: " ",
                ..stated()
            },
        ),
        (
            "a cue of two lines",
            Guide {
                cue: "a\nb",
                ..stated()
            },
        ),
        (
            "no words",
            Guide {
                words: &[],
                ..stated()
            },
        ),
        (
            "words nothing can match",
            Guide {
                words: &["greet", "--"],
                ..stated()
            },
        ),
        (
            "no paths",
            Guide {
                paths: &[],
                ..stated()
            },
        ),
        (
            "no body",
            Guide {
                body: "\n",
                ..stated()
            },
        ),
        (
            "a long body",
            Guide {
                body: too_long,
                ..stated()
            },
        ),
    ] {
        assert!(!all_stated(&[stated(), guide]), "{what}");
    }
}

#[test]
fn a_guide_is_called_for_by_whole_words_of_the_title_the_body_or_the_discussion() {
    let calls = |field: &str, text: &str| {
        let mut answer = raw_answer(&[]);
        *answer.pointer_mut(field).unwrap() = text.into();
        stated().is_called_for_by(&from_raw(&answer).unwrap())
    };
    for field in ["/title", "/body", "/comments/1/body"] {
        assert!(calls(field, "Send a Greeting\n`card`, please."), "{field}");
        assert!(calls(field, "greeting-card"), "{field}");
        for other in ["Send greeting cards.", "a card, a greeting", "greeting"] {
            assert!(!calls(field, other), "{field}: {other}");
        }
    }
    assert!(
        !calls("/blockedBy/nodes/0/title", "greeting card"),
        "Another issue's title is not this assignment's work"
    );
}
