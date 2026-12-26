#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{
    AnswerByEye, CheckByEye, Clock, NeededChecks, OwnerCheck, OwnerChecks, OwnerScope, Places,
    Repo, SeenOnTheseFiles, VERIFIED_PARTS, Verified, WhatToLookAt,
};
use support::{Harness, git, run_check};

const LOOK: &str = "page look";
const PAGE: &str = "pages/index.html";
const ELSEWHERE: &str = "src/lib.rs";

fn what_to_look_at(should_see: &str) -> WhatToLookAt {
    WhatToLookAt {
        do_this: String::from("Open the page."),
        should_see: String::from(should_see),
    }
}

fn look(should_see: &str) -> CheckByEye {
    CheckByEye::new(LOOK, what_to_look_at(should_see), ["pages/**"]).unwrap()
}

struct World {
    harness: Harness,
    scope: OwnerScope,
}

impl World {
    fn new() -> World {
        let harness = Harness::new();
        git(&harness.root, &["checkout", "-q", "-b", "work"]);
        let suite = OwnerCheck::from(run_check("suite", "suite"))
            .covers(["src/**"])
            .unwrap();
        let scope = OwnerScope::new(harness.root.clone(), Vec::new(), None)
            .with_checks([suite])
            .with_checks_by_eye(vec![look("The title is centred.")]);
        World { harness, scope }
    }

    fn writes(&self, file: &str, text: &str) {
        let path = self.scope.checkout.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn commits(&self) {
        git(&self.harness.root, &["add", "-A"]);
        git(&self.harness.root, &["commit", "-q", "-m", "the change"]);
    }

    fn needed(&self) -> NeededChecks {
        self.scope
            .needed_checks(
                &mut self.harness.store(),
                &*self.harness.os,
                self.harness.clock.now(),
                &Repo::new(&self.harness.root),
                &OwnerChecks::new(),
            )
            .unwrap()
    }

    fn seen(&self) -> SeenOnTheseFiles {
        let needed = self.needed();
        assert_eq!(needed.by_eye.len(), 1, "{needed:?}");
        needed.by_eye[0].on_these_files.clone()
    }

    fn waits(&self) -> bool {
        self.seen() == SeenOnTheseFiles::WaitsForAPerson
    }

    fn verified(&self) -> Verified {
        self.scope
            .verified(
                &mut self.harness.store(),
                &*self.harness.os,
                self.harness.clock.now(),
                &Repo::new(&self.harness.root),
                &OwnerChecks::new(),
                VERIFIED_PARTS,
            )
            .unwrap()
    }

    fn saw(&self, check: &str, as_it_should_be: bool, said: &str) -> Result<(), String> {
        let answer = AnswerByEye {
            check: check.to_owned(),
            as_it_should_be,
            said: said.to_owned(),
        };
        self.scope
            .answer_by_eye(
                &mut self.harness.store(),
                self.harness.clock.now(),
                &Repo::new(&self.harness.root),
                &answer,
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

#[test]
fn a_change_under_its_paths_waits_for_a_person_until_one_answers() {
    let world = World::new();
    world.writes(ELSEWHERE, "one\n");
    assert!(world.needed().by_eye.is_empty(), "nothing under its paths");

    world.writes(PAGE, "one\n");
    let needed = world.needed();
    assert!(needed.covered_by_no_check.is_empty(), "{needed:?}");
    let words = needed.in_words();
    let waiting = "- page look, called for by pages/index.html: waits for a person, since no command can judge it. To do: Open the page. To be seen: The title is centred.";
    assert!(words.contains(waiting), "{words}");
    let verified = world.verified();
    assert!(verified.checked.is_empty());
    assert!(
        verified
            .at_a_stop()
            .contains("page look (waits for a person)"),
        "{}",
        verified.at_a_stop()
    );

    world.saw(LOOK, true, "The title  is\ncentred").unwrap();
    let SeenOnTheseFiles::AsItShouldBe(person) = world.seen() else {
        panic!("{:?}", world.seen());
    };
    assert_eq!(person.said, "The title is centred");
    let verified = world.verified();
    assert_eq!(
        verified.checked[0].seen.as_deref(),
        Some("The title is centred")
    );
    assert!(verified.failed.is_empty());
}

#[test]
fn an_edit_under_its_paths_opens_it_and_one_elsewhere_or_a_commit_does_not() {
    let world = World::new();
    world.writes(PAGE, "one\n");
    world.saw(LOOK, true, "good").unwrap();
    world.writes(ELSEWHERE, "one\n");
    world.writes("page.html", "not under its paths\n");
    assert!(!world.waits(), "an edit elsewhere");
    world.commits();
    assert!(!world.waits(), "a commit of the same files");

    world.writes(PAGE, "two\n");
    assert!(world.waits(), "an edit of a file it covers");
    world.writes(PAGE, "one\n");
    assert!(!world.waits(), "the files the person saw are back");
    world.writes("pages/other.html", "new\n");
    assert!(world.waits(), "a new file under its paths");
    std::fs::remove_file(world.scope.checkout.join("pages/other.html")).unwrap();
    git(&world.harness.root, &["mv", PAGE, "pages/moved.html"]);
    assert!(world.waits(), "a renamed file under its paths");
}

#[test]
fn an_answer_of_not_as_it_should_be_is_a_failure_with_its_sentence_until_a_later_answer() {
    let world = World::new();
    world.writes(PAGE, "one\n");
    world.saw(LOOK, false, "The title sits left").unwrap();
    let words = world.needed().in_words();
    assert!(
        words.contains("failed: a person saw") && words.contains("\"The title sits left\""),
        "{words}"
    );
    let verified = world.verified();
    assert_eq!(verified.failed.len(), 1, "{verified:?}");
    let places = Places::of(&world.harness.state_dir, Some(&world.harness.root)).unwrap();
    for said in [verified.in_words(), verified.for_a_pull_request(&places)] {
        assert!(said.contains("The title sits left"), "{said}");
    }
    world.saw(LOOK, true, "It was the zoom").unwrap();
    assert!(matches!(world.seen(), SeenOnTheseFiles::AsItShouldBe(_)));
}

#[test]
fn an_answer_does_not_count_for_a_check_that_asks_for_something_else() {
    let mut world = World::new();
    world.writes(PAGE, "one\n");
    world.saw(LOOK, true, "good").unwrap();
    world.scope.by_eye = vec![look("The title is blue.")];
    assert!(world.waits());
}

#[test]
fn an_answer_that_could_count_for_nothing_is_refused_and_not_kept() {
    let world = World::new();
    let why = world.saw(LOOK, true, "good").unwrap_err();
    assert!(
        why.contains("no change in") && why.contains("pages/**"),
        "{why}"
    );
    world.writes(PAGE, "one\n");
    let why = world.saw("suite", true, "good").unwrap_err();
    assert!(why.contains(LOOK), "{why}");
    let why = world.saw(LOOK, true, " \n").unwrap_err();
    assert!(why.contains("say in a sentence"), "{why}");
    assert!(world.waits());
}

#[test]
fn a_check_by_eye_with_a_part_left_out_is_refused_and_told_which() {
    let whole = || what_to_look_at("It glows.");
    let unsaid = || what_to_look_at(" ");
    let none: [&str; 0] = [];
    for (made, lacks) in [
        (CheckByEye::new(" ", whole(), ["a"]), "a name"),
        (CheckByEye::new("glow", unsaid(), ["a"]), "should_see"),
        (CheckByEye::new("glow", whole(), none), "the paths"),
        (CheckByEye::new("glow", whole(), ["a["]), "does not parse"),
    ] {
        let why = made.unwrap_err().to_string();
        assert!(why.contains(lacks), "{why}");
    }
}
