#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::path::Path;

use super::*;
use crate::intake::tests::{from_raw, raw_answer};

pub fn all_called_for() -> Vec<CalledFor> {
    GUIDES
        .iter()
        .filter(|guide| !guide.called_for_by("words").is_empty())
        .map(|guide| CalledFor {
            name: guide.name.clone(),
            cue: guide.cue.clone(),
            file: serde_json::from_value(wf::json!({"name": file_name(&guide.name), "bytes": 9}))
                .unwrap(),
        })
        .collect()
}

pub fn names() -> impl Iterator<Item = &'static str> {
    GUIDES.iter().map(|guide| guide.name.as_str())
}

impl Guides {
    pub fn of(guides: &'static [Guide], moment: Moment) -> Guides {
        let placed = guides.iter().map(|guide| Placed {
            guide,
            moment,
            held_out: None,
        });
        Guides {
            placed: placed.collect(),
            others: Moment::Never,
        }
    }

    pub fn names(&self) -> impl Iterator<Item = &'static str> {
        self.placed.iter().map(|placed| placed.guide.name.as_str())
    }

    pub fn take_away(&mut self, name: &str) {
        self.placed.retain(|placed| placed.guide.name != name);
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
fn a_guide_is_held_out_by_the_name_of_one_there_is_and_until_a_named_issue_closes() {
    for held in HELD_OUT {
        assert!(
            names().any(|name| name == held.guide),
            "HELD_OUT in crates/harness/src/guide.rs holds out {:?}, which is no guide of this repo: take the entry out, or spell it as the guide's file",
            held.guide
        );
        let (_, number) = held.until_closed.split_once('#').unwrap();
        assert!(number.parse::<u64>().is_ok(), "{held:?}");
        assert!(!held.why.is_empty(), "{held:?}");
    }
}

#[test]
fn a_moment_named_for_one_guide_holds_over_its_own_cue_and_over_being_held_out() {
    let name = GUIDES[0].name.as_str();
    let held = [HeldOut {
        guide: "machine-first",
        why: "made up",
        until_closed: "o/r#1",
    }];
    for list in [&[][..], &held] {
        for moment in [Moment::UpFront, Moment::Cue, Moment::Edit] {
            let mut guides = Guides::at_their_own_cues_but(list);
            guides.place(name, moment).unwrap();
            assert_eq!(guides.moment_of(name), moment);
            assert_eq!(guides.moment_of("another"), Moment::OwnCue);
            assert!(guides.place(name, Moment::Edit).is_err());
            let not_by_the_hook = match moment {
                Moment::Edit => BTreeSet::new(),
                _ => BTreeSet::from([name.to_owned()]),
            };
            assert_eq!(guides.given_by_the_hook(), Given::AllBut(not_by_the_hook));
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
