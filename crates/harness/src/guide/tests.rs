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
            file: serde_json::from_value(wf::json!({"name": file_name(guide), "bytes": 9}))
                .unwrap(),
        })
        .collect()
}

pub fn names() -> impl Iterator<Item = &'static str> {
    GUIDES.iter().map(|guide| guide.name.as_str())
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
        self.0.iter().map(|placed| placed.guide.name.as_str())
    }

    pub fn take_away(&mut self, name: &str) {
        self.0.retain(|placed| placed.guide.name != name);
    }
}

#[test]
fn every_guide_of_this_repo_is_whole_and_built_in_and_about_paths_that_exist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let found = guides::in_checkout(&root).unwrap();
    assert_eq!(found.faults, [""; 0]);
    let built_in: BTreeSet<&Path> = FILES.iter().map(|(file, _)| Path::new(file)).collect();
    let there: BTreeSet<&Path> = found.guides.iter().map(Guide::file).collect();
    assert_eq!(
        built_in, there,
        "Name each guide of the repo in FILES in crates/harness/src/guide.rs, so an arm can offer it"
    );
    assert_eq!(
        GUIDES.len(),
        FILES.len(),
        "An arm offers a guide without a checkout: give each one in FILES a body instead of from"
    );
    for guide in &found.guides {
        for glob in guide.called_for_by("paths") {
            let folder = glob.split(['*', '?', '[', '{']).next().unwrap();
            assert!(
                root.join(guide.folder()).join(folder).exists(),
                "{} is about {glob}, which is gone: name where its subject lives now",
                guide.name
            );
        }
    }
}

#[test]
fn a_guide_is_called_for_by_its_words_in_the_title_the_body_or_the_discussion() {
    let guide = Guide::read(
        Path::new("guides/greet.md"),
        "+++\ncue = \"This may greet.\"\nwords = [\"greeting card\"]\n+++\nGreet the reader.",
    )
    .unwrap();
    let calls = |field: &str, text: &str| {
        let mut answer = raw_answer(&[]);
        *answer.pointer_mut(field).unwrap() = text.into();
        is_called_for_by(&guide, &from_raw(&answer).unwrap())
    };
    for field in ["/title", "/body", "/comments/1/body"] {
        assert!(calls(field, "Send a Greeting\n`card`, please."), "{field}");
        assert!(!calls(field, "Send greeting cards."), "{field}");
    }
    assert!(
        !calls("/blockedBy/nodes/0/title", "greeting card"),
        "Another issue's title is not this assignment's work"
    );
}
