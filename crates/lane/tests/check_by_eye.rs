#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use jiff::Timestamp;
use lane::{
    ATTACHED_PICTURES_DIR, ATTACHED_PICTURES_KEPT_FOR, AnswerByEye, AttachedPicture, CheckByEye,
    Clock, NeededChecks, OperatorCheck, OwnerChecks, OwnerScope, PICTURE_BYTES_AT_MOST,
    PictureToAttach, Places, Repo, SeenOnTheseFiles, TakenWhen, VERIFIED_PARTS, Verified,
    WhatToLookAt,
};
use support::{Harness, git, run_check};

const LOOK: &str = "page look";
const PAGE: &str = "pages/index.html";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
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
        let suite = OperatorCheck::from(run_check("suite", "suite"))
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

    fn picture(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let file = self.harness.state_dir.join(name);
        std::fs::create_dir_all(&self.harness.state_dir).unwrap();
        std::fs::write(&file, bytes).unwrap();
        file
    }

    fn attaches_at(
        &self,
        now: Timestamp,
        taken: TakenWhen,
        file: &Path,
        shows: &str,
    ) -> Result<AttachedPicture, String> {
        let picture = PictureToAttach {
            check: String::from(LOOK),
            taken,
            file: file.to_path_buf(),
            shows: String::from(shows),
        };
        let repo = Repo::new(&self.harness.root);
        self.scope
            .attach_picture(&self.harness.store(), now, &repo, &picture)
            .map_err(|error| error.to_string())
    }

    fn attaches(&self, taken: TakenWhen, shows: &str) {
        let file = self.picture("shot", &[PNG, shows.as_bytes()].concat());
        self.attaches_at(self.harness.clock.now(), taken, &file, shows)
            .unwrap();
    }

    fn pictures(&self) -> Vec<(TakenWhen, String, bool)> {
        self.needed().by_eye[0]
            .pictures
            .iter()
            .map(|one| (one.taken, one.shows.clone(), one.older_than_the_files))
            .collect()
    }

    fn after_is_older(&self) -> bool {
        let after = |(taken, _, older)| (taken == TakenWhen::After).then_some(older);
        self.pictures().into_iter().find_map(after).unwrap()
    }

    fn sets_the_time_of(&self, file: &str, time: SystemTime) {
        std::fs::File::options()
            .write(true)
            .open(self.scope.checkout.join(file))
            .unwrap()
            .set_modified(time)
            .unwrap();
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

#[test]
fn pictures_are_named_beside_the_check_and_attaching_them_settles_nothing() {
    let world = World::new();
    world.attaches(TakenWhen::Before, "The title\n sits left");
    world.writes(PAGE, "one\n");
    world.attaches(TakenWhen::After, "The title is centred");
    let before = (
        TakenWhen::Before,
        String::from("The title sits left"),
        false,
    );
    let after = (
        TakenWhen::After,
        String::from("The title is centred"),
        false,
    );
    assert_eq!(world.pictures(), [before, after]);
    assert!(world.waits());
    let verified = world.verified();
    assert!(verified.checked.is_empty() && verified.failed.is_empty());

    let needed = world.needed();
    let words = needed.in_words();
    for picture in &needed.by_eye[0].pictures {
        assert!(words.contains(picture.file.to_str().unwrap()), "{words}");
        let kept = std::fs::read(&picture.file).unwrap();
        assert!(kept.starts_with(PNG));
    }
    world.saw(LOOK, true, "good").unwrap();
    assert_eq!(world.pictures().len(), 2);
}

#[test]
fn an_after_picture_is_older_once_the_files_differ_whatever_their_times_say() {
    let world = World::new();
    world.writes(PAGE, "one\n");
    world.attaches(TakenWhen::Before, "left");
    world.attaches(TakenWhen::After, "centred");
    let long_ago = SystemTime::UNIX_EPOCH;
    let far_ahead = long_ago + std::time::Duration::from_hours(100 * 365 * 24);

    world.sets_the_time_of(PAGE, far_ahead);
    assert!(!world.after_is_older(), "touched, with the same content");
    world.writes(ELSEWHERE, "one\n");
    world.commits();
    assert!(!world.after_is_older(), "an edit elsewhere and a commit");

    world.writes(PAGE, "two\n");
    world.sets_the_time_of(PAGE, long_ago);
    assert!(world.after_is_older(), "edited, with a time before it");
    assert!(
        world.needed().in_words().contains("older than the files"),
        "{}",
        world.needed().in_words()
    );
    assert!(!world.pictures()[0].2, "one from before is never older");

    world.attaches(TakenWhen::After, "centred and blue");
    let shown: Vec<(String, bool)> = world
        .pictures()
        .into_iter()
        .filter(|(taken, _, _)| *taken == TakenWhen::After)
        .map(|(_, shows, older)| (shows, older))
        .collect();
    let expected = [("centred and blue", false), ("centred", true)];
    assert_eq!(
        shown,
        expected.map(|(shows, older)| (shows.to_owned(), older))
    );

    world.writes(PAGE, "one\n");
    world.attaches(TakenWhen::After, "centred and blue");
    assert_eq!(
        world.pictures().len(),
        3,
        "attached again, it is one picture"
    );
}

#[test]
fn what_is_no_picture_or_too_large_or_says_nothing_is_refused_and_not_kept() {
    let world = World::new();
    world.writes(PAGE, "one\n");
    let mut large = PNG.to_vec();
    large.resize(PICTURE_BYTES_AT_MOST + 1, 0);
    let page = b"<!doctype html><p>a page</p>";
    let at_most = world.picture("at-most.txt", &large[..PICTURE_BYTES_AT_MOST]);
    for (file, shows, why) in [
        (world.picture("page.png", page), "it", "first bytes"),
        (world.picture("empty.mp4", b""), "it", "first bytes"),
        (world.picture("large.png", &large), "it", "more than"),
        (world.harness.root.clone(), "it", "not a regular file"),
        (world.harness.root.join("none.png"), "it", "none.png"),
        (at_most.clone(), " \n", "say in a line"),
    ] {
        let now = world.harness.clock.now();
        let refused = world.attaches_at(now, TakenWhen::After, &file, shows);
        let said = refused.unwrap_err();
        assert!(said.contains(why), "{said}");
    }
    assert!(!world.harness.state_dir.join(ATTACHED_PICTURES_DIR).exists());
    let now = world.harness.clock.now();
    let kept = world.attaches_at(now, TakenWhen::After, &at_most, "it");
    assert_eq!(kept.unwrap().media_type(), "image/png");
}

#[test]
fn an_after_picture_needs_a_change_to_show() {
    let world = World::new();
    world.writes(ELSEWHERE, "one\n");
    let file = world.picture("shot.png", PNG);
    let now = world.harness.clock.now();
    let refused = world.attaches_at(now, TakenWhen::After, &file, "it");
    let said = refused.unwrap_err();
    assert!(
        said.contains("no change in") && said.contains("pages/**"),
        "{said}"
    );
}

#[test]
fn a_picture_shows_for_its_own_branch_and_one_from_before_a_branch_for_the_one_begun_there() {
    let world = World::new();
    let git = |args: &[&str]| git(&world.harness.root, args);
    git(&["checkout", "-q", "main"]);
    world.attaches(TakenWhen::Before, "on main");
    git(&["checkout", "-q", "-b", "one"]);
    world.writes(PAGE, "one\n");
    world.attaches(TakenWhen::After, "on one");
    assert_eq!(world.pictures().len(), 2);
    git(&["checkout", "-q", "-b", "two"]);
    let shown: Vec<String> = world.pictures().into_iter().map(|one| one.1).collect();
    assert_eq!(shown, ["on main"]);
    git(&["checkout", "-q", "one"]);
    assert_eq!(world.pictures().len(), 2);
}

#[test]
fn a_picture_leaves_with_its_record_once_it_is_old() {
    let world = World::new();
    world.writes(PAGE, "one\n");
    let now = world.harness.clock.now();
    let old = world.picture("old", &[PNG, b"old"].concat());
    let new = world.picture("new", &[PNG, b"new"].concat());
    let old = world
        .attaches_at(now, TakenWhen::After, &old, "old")
        .unwrap();
    std::fs::File::options()
        .write(true)
        .open(&old.file)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH)
        .unwrap();
    let within = now + ATTACHED_PICTURES_KEPT_FOR;
    world
        .attaches_at(within, TakenWhen::After, &new, "new")
        .unwrap();
    assert!(old.file.exists(), "its record still names it");
    let later = within + jiff::SignedDuration::from_secs(1);
    let new = world
        .attaches_at(later, TakenWhen::After, &new, "new")
        .unwrap();
    assert!(!old.file.exists() && new.file.exists());
    assert_eq!(world.pictures().len(), 1);
}
