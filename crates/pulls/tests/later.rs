#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pulls::{LEFT_STARTS, Left, Note, NoteAsk, NoteDid, later};
use serde_json::{Value, json};
use wf::{CheckRecord, Checkout, DefaultBranch, Gh, Starting, Timestamp};

const WRITTEN: &str = "## What changed\n\nThe lamp is on";
const GH: &str = r#"#!/bin/sh
cd 'DIR'
case "$*" in
  "pr edit 7 --body "*) printf %s "$5" > sent; exit 0;;
  *"query PullRequestNotes("*) exec cat noted;;
esac
echo "no answer to $*" >&2
exit 1
"#;

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("gh");
        let script = GH.replace("DIR", &dir.path().display().to_string());
        os::write_program(&program, script).unwrap();
        let at: Timestamp = "2026-01-02T05:00:00Z".parse().unwrap();
        let mut gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(at))
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        let world = World { dir, gh };
        world.stands(WRITTEN, &[]);
        world
    }

    fn stands(&self, body: &str, changes: &[(&str, Value)]) {
        let mut one = json!({
            "url": "https://github.com/o/r/pull/7", "state": "OPEN", "body": body,
            "viewerDidAuthor": true,
        });
        for (field, value) in changes {
            one[*field] = value.clone();
        }
        let answer = json!({"data": {"repository": {"nameWithOwner": "o/r", "pullRequest": one}}});
        std::fs::write(self.dir.path().join("noted"), answer.to_string()).unwrap();
    }

    fn asks(&self, asked: NoteAsk) -> Result<Left, String> {
        let root = self.dir.path();
        later(
            &Checkout {
                root,
                gh: &self.gh,
                state_dir: &root.join("state"),
                default_branch: &DefaultBranch::default(),
                session: None,
                record: CheckRecord::none(),
                starting: &Starting::of(lane::Repo::new(root)),
            },
            Some(7),
            asked,
        )
        .map_err(|error| format!("{error:#}"))
    }

    fn sent(&self) -> Option<String> {
        let sent = self.dir.path().join("sent");
        let body = std::fs::read_to_string(&sent).ok()?;
        std::fs::remove_file(sent).unwrap();
        self.stands(&body, &[]);
        Some(body)
    }
}

fn adds(title: &str, reason: &str, place: &str) -> NoteAsk {
    NoteAsk::Add {
        note: Note::new(title, reason, place),
        another: false,
    }
}

#[test]
fn a_note_in_other_words_for_the_same_place_is_offered_as_a_double_and_added_only_when_asked_again()
{
    let world = World::new();
    let first = || adds("Retry the upload", "It needs a clock", "src/send.rs:40");
    assert_eq!(world.asks(first()).unwrap().did, NoteDid::Added);
    let body = world.sent().unwrap();
    assert!(
        body.starts_with(WRITTEN) && body.contains(LEFT_STARTS),
        "{body}"
    );
    assert_eq!(world.asks(first()).unwrap().did, NoteDid::StoodThere);

    let again = Note::new(
        "Handle a dropped network",
        "Sending gives up",
        "`./src/send.rs:52`",
    );
    let asks = |another| NoteAsk::Add {
        note: again.clone(),
        another,
    };
    let offered = world.asks(asks(false)).unwrap_err();
    assert!(
        offered.contains("not added") && offered.contains("Retry the upload (src/send.rs:40)"),
        "{offered}"
    );
    let close = world.asks(adds("Retry uploads", "It gives up", "src/other.rs"));
    assert!(close.unwrap_err().contains("not added"));
    assert_eq!(world.sent(), None);
    assert_eq!(world.asks(asks(true)).unwrap().notes.len(), 2);
}

#[test]
fn a_note_that_is_dealt_with_goes_and_the_description_follows() {
    let world = World::new();
    let left = world.asks(adds("Retry the upload", "It needs a clock", "src/send.rs"));
    let name = left.unwrap().notes[0].name.clone();
    world.sent().unwrap();
    let unknown = world.asks(NoteAsk::Remove(String::from("other")));
    assert!(unknown.unwrap_err().contains(&name));
    assert_eq!(world.asks(NoteAsk::List).unwrap().notes.len(), 1);
    assert_eq!(world.sent(), None);
    let left = world.asks(NoteAsk::Remove(name)).unwrap();
    assert_eq!((left.did, left.notes.len()), (NoteDid::TakenOut, 0));
    assert_eq!(world.sent().unwrap(), WRITTEN);
}

#[test]
fn what_may_not_stand_in_a_description_or_belongs_to_another_is_refused() {
    let world = World::new();
    for (title, reason, place, why) in [
        ("Retry", " ", "src/send.rs", "the reason is empty"),
        (
            "Fixes #12 for good",
            "It is half done",
            "src/send.rs",
            "close #12",
        ),
        (
            "Retry",
            "See /home/ada/notes",
            "src/send.rs",
            "path of this machine",
        ),
        (
            "Retry",
            "<!-- /wf:left -->",
            "src/send.rs",
            "marker of wf's",
        ),
    ] {
        let refused = world.asks(adds(title, reason, place)).unwrap_err();
        assert!(refused.contains(why), "{why}: {refused}");
    }
    let note = || adds("Retry the upload", "It needs a clock", "src/send.rs");
    for (field, value, why) in [
        ("state", json!("MERGED"), "no longer open"),
        ("viewerDidAuthor", json!(false), "another account"),
    ] {
        world.stands(WRITTEN, &[(field, value)]);
        let refused = world.asks(note()).unwrap_err();
        assert!(refused.contains(why), "{why}: {refused}");
    }
    assert_eq!(world.sent(), None);
}
