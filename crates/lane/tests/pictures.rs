#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::PathBuf;

use jiff::SignedDuration;
use lane::{Clock, Cx, Download, Gathered, Gh, IssueRef, Said, Stop, WordsFrom};
use store::Store;
use support::{Harness, SessionPlan, ask, captured};
use tracker::{Claim, NewUnit, Tracker};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nthe button, cut off";
const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const SEEN: &str = "seen.png";

struct Outside {
    dir: PathBuf,
    words_from: WordsFrom,
}

fn uploaded(id: &str) -> String {
    format!("https://github.com/user-attachments/assets/{id}")
}

fn signed(id: &str) -> String {
    format!("https://private-user-images.githubusercontent.com/1/2-{id}.png?jwt=made-up")
}

fn shows(address: &str) -> String {
    format!(r#"<p><a href="{address}"><img src="{address}" alt="image"></a></p>"#)
}

impl Outside {
    fn of(harness: &Harness) -> Outside {
        let dir = harness.dir.path().join("outside");
        std::fs::create_dir_all(&dir).unwrap();
        let at = dir.display();
        os::write_program(
            dir.join("gh"),
            format!(
                r#"#!/bin/sh
printf '%s\n' "$*" >> '{at}/gh-calls'
case "$*" in
  *graphql*) cat '{at}/written' ;;
  *repos/o/r/issues/7/comments*) cat '{at}/comments' ;;
  *repos/o/r/issues/7) cat '{at}/issue' ;;
  *) exit 1 ;;
esac
"#
            ),
        )
        .unwrap();
        os::write_program(
            dir.join("download"),
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{at}/arguments'\ncat >> '{at}/downloads'\ncat '{at}/served'\n"
            ),
        )
        .unwrap();
        let outside = Outside {
            dir,
            words_from: WordsFrom::Everyone,
        };
        outside.renders(&shows(&signed(ID)), &[]);
        outside.serves(PNG);
        outside
    }

    fn renders(&self, body: &str, comments: &[(&str, &str)]) {
        let issue = serde_json::json!({
            "node_id": "I_7", "body_html": body, "comments": comments.len(),
        });
        let pages: String = comments
            .iter()
            .map(|(id, html)| serde_json::json!([{"node_id": id, "body_html": html}]).to_string())
            .collect();
        std::fs::write(self.dir.join("issue"), issue.to_string()).unwrap();
        std::fs::write(self.dir.join("comments"), pages).unwrap();
    }

    fn serves(&self, bytes: &[u8]) {
        std::fs::write(self.dir.join("served"), bytes).unwrap();
    }

    fn lines(&self, name: &str) -> Vec<String> {
        std::fs::read_to_string(self.dir.join(name))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    fn gathers(
        &self,
        harness: &Harness,
        store: &mut Store,
        claim: &Claim,
        texts: &[&str],
    ) -> Result<Vec<Gathered>, Stop> {
        let mut setup = harness.setup(store, &harness.worker);
        setup.settings.download = Download {
            program: self.dir.join("download"),
            ..Download::default()
        };
        let mut cx = Cx::new(&mut setup, claim);
        let workspace = cx.workspace()?;
        self.gathers_in(&mut cx, &workspace, texts)
    }

    fn gathers_in(
        &self,
        cx: &mut Cx<'_>,
        workspace: &lane::Workspace,
        texts: &[&str],
    ) -> Result<Vec<Gathered>, Stop> {
        let gh = Gh {
            program: self.dir.join("gh"),
            words_from: self.words_from,
            ..cx.gh().clone()
        };
        let at = IssueRef {
            repo: String::from("o/r"),
            number: 7,
        };
        cx.gather_pictures(workspace, texts, |tree| gh.rendered_issue(&tree.path, &at))
    }
}

fn steps(harness: &Harness) -> usize {
    support::effects(harness)
        .iter()
        .filter(|(_, _, kind, _)| kind == lane::PICTURES_STEP)
        .count()
}

fn read(harness: &Harness, claim: &Claim, gathered: &Gathered) -> Vec<u8> {
    let tree = lane::work_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    std::fs::read(tree.join(gathered.relative_path())).unwrap()
}

#[test]
fn a_linked_picture_is_in_the_gathered_folder_named_in_the_prompt_and_in_no_commit() {
    let harness = Harness::new();
    let outside = Outside::of(&harness);
    let claim = harness.claim("mend the button");
    let name = ".wf-gathered/picture-1-open-the-settings.png";
    harness.plan(SessionPlan {
        copies: vec![(name.to_owned(), SEEN.to_owned())],
        submits: vec![(lane::Submitted::Done, String::from("looked"))],
        then: vec![support::exited(0)],
        ..SessionPlan::default()
    });
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.settings.download.program = outside.dir.join("download");
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    let text = format!(
        "Open the settings.\n\n![image]({})\n\nSave is cut off.",
        uploaded(ID)
    );
    let (gathered, capture) = captured(|| outside.gathers_in(&mut cx, &workspace, &[&text]));
    let gathered = gathered.unwrap();
    assert_eq!(gathered.len(), 1, "{gathered:?}");
    assert_eq!(read(&harness, &claim, &gathered[0]), PNG);
    assert_eq!(capture.named("gather.ended").len(), 1);
    assert_eq!(
        outside.lines("downloads"),
        [format!("url = \"{}\"", signed(ID))]
    );
    assert!(
        outside
            .lines("arguments")
            .iter()
            .all(|line| !line.contains("jwt")),
        "an address that opens a private picture stays out of the process list"
    );

    let mut asked = ask("Copy the picture.");
    asked.read_first = gathered;
    let Said::Done { candidate, .. } = cx.session(&workspace, &asked).unwrap() else {
        panic!("the session did not finish");
    };
    let prompts = harness.state_dir.join(lane::PROMPTS_DIR);
    let prompt = std::fs::read_to_string(prompts.join("t1.a1.s2.txt")).unwrap();
    let line = format!(
        "\n- `{name}` ({} bytes), a picture to open and look at, linked in the text at: Open the settings. [picture] Save is cut off.\n",
        PNG.len()
    );
    assert!(prompt.contains(&line), "{prompt}");
    assert_eq!(
        support::git(
            &harness.root,
            &["diff", "--name-only", &workspace.base, candidate.commit()]
        ),
        SEEN,
        "only the copy the session made itself is committed"
    );
    let journal: String = harness
        .sql()
        .query_row(
            "SELECT group_concat(input || coalesce(result, '')) FROM effect",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!journal.contains("jwt"), "{journal}");
}

#[test]
fn a_replay_fetches_nothing_and_gives_the_attempt_the_picture_it_began_with() {
    let harness = Harness::new();
    let outside = Outside::of(&harness);
    let claim = harness.claim("mend the button");
    let text = format!("<img src=\"{}\">", uploaded(ID));
    let mut store = harness.store();
    let first = outside
        .gathers(&harness, &mut store, &claim, &[&text])
        .unwrap();
    outside.serves(b"GIF89a something else by now");
    let tree = lane::work_tree(&harness.state_dir, claim.unit.id, claim.attempt);
    std::fs::remove_dir_all(lane::gathered_dir(&tree)).unwrap();
    let replayed = outside
        .gathers(&harness, &mut store, &claim, &[&text])
        .unwrap();
    assert_eq!(replayed, first);
    assert_eq!(read(&harness, &claim, &replayed[0]), PNG);
    assert_eq!(outside.lines("downloads").len(), 1);
    assert_eq!(outside.lines("gh-calls").len(), 1);

    let kept = std::fs::read_dir(harness.state_dir.join(lane::PICTURES_DIR))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    std::fs::write(kept.path(), "damaged").unwrap();
    let refused = outside.gathers(&harness, &mut store, &claim, &[&text]);
    assert!(
        matches!(&refused, Err(Stop::GatherFailed { why, .. }) if why.contains("no longer holds the bytes")),
        "{refused:?}"
    );
}

#[test]
fn a_link_to_another_host_is_left_as_text_and_calls_nothing() {
    let harness = Harness::new();
    let outside = Outside::of(&harness);
    let claim = harness.claim("mend the button");
    let text = format!(
        "![a](https://x.test/a.png)\n![b](http://127.0.0.1/{ID}.png)\n<img src=\"https://github.com@x.test/user-attachments/assets/{ID}\">\n![c](file:///etc/{ID}.png)"
    );
    let mut store = harness.store();
    let gathered = outside
        .gathers(&harness, &mut store, &claim, &[&text])
        .unwrap();
    assert_eq!(gathered, []);
    assert_eq!(steps(&harness), 0);
    assert_eq!(outside.lines("gh-calls"), [""; 0]);
    assert_eq!(outside.lines("downloads"), [""; 0]);
}

#[test]
fn an_upload_rendered_with_an_address_on_another_host_is_not_fetched() {
    let harness = Harness::new();
    let outside = Outside::of(&harness);
    outside.renders(&shows(&format!("https://x.test/1/2-{ID}.png")), &[]);
    let claim = harness.claim("mend the button");
    let mut store = harness.store();
    let gathered = outside
        .gathers(
            &harness,
            &mut store,
            &claim,
            &[&format!("![]({})", uploaded(ID))],
        )
        .unwrap();
    assert_eq!(gathered.len(), 1, "{gathered:?}");
    assert_eq!(gathered[0].name(), lane::PICTURES_LEFT_OUT);
    assert_eq!(outside.lines("downloads"), [""; 0]);
}

#[test]
fn a_download_that_is_no_picture_is_refused_by_its_first_bytes_and_the_session_is_told() {
    let harness = Harness::new();
    let outside = Outside::of(&harness);
    outside.serves(b"<html>picture.png</html>");
    let claim = harness.claim("mend the button");
    let mut store = harness.store();
    let text = format!("The menu: ![picture.png]({})", uploaded(ID));
    let (gathered, capture) = captured(|| {
        outside
            .gathers(&harness, &mut store, &claim, &[&text])
            .unwrap()
    });
    assert_eq!(gathered.len(), 1, "{gathered:?}");
    assert!(!gathered[0].is_picture());
    let told = String::from_utf8(read(&harness, &claim, &gathered[0])).unwrap();
    assert_eq!(
        told,
        "The menu: [picture.png]\n  not here: its first bytes are not those of a PNG, JPEG, GIF or WebP picture\n"
    );
    assert_eq!(capture.named("gather.picture_left_out").len(), 1);
    let kept = std::fs::read_dir(harness.state_dir.join(lane::PICTURES_DIR));
    assert!(kept.is_err(), "nothing refused is kept");
}

#[test]
fn only_a_text_the_factory_trusts_gives_a_picture_its_address() {
    let harness = Harness::new();
    let mut outside = Outside::of(&harness);
    outside.words_from = WordsFrom::SignedInAccount;
    let other = "7c9e6679-7425-40de-944b-e07fc1f90ae7";
    outside.renders(
        "<p>no picture</p>",
        &[
            ("IC_keeper", &shows(&signed(ID))),
            ("IC_stranger", &shows(&signed(other))),
        ],
    );
    let account = |login: &str| serde_json::json!({"login": login, "__typename": "User"});
    let node = |id: &str, by: &str| serde_json::json!({"id": id, "author": account(by), "editor": null, "lastEditedAt": null});
    let written = serde_json::json!({"data": {"viewer": account("keeper"), "nodes": [
        node("I_7", "keeper"), node("IC_keeper", "keeper"), node("IC_stranger", "stranger"),
    ]}});
    std::fs::write(outside.dir.join("written"), written.to_string()).unwrap();
    let claim = harness.claim("mend the button");
    let mut store = harness.store();
    let texts = [uploaded(ID), uploaded(other)].map(|address| format!("![]({address})"));
    let gathered = outside
        .gathers(&harness, &mut store, &claim, &[&texts[0], &texts[1]])
        .unwrap();
    let names: Vec<&str> = gathered.iter().map(Gathered::name).collect();
    assert_eq!(names, ["picture-1.png", lane::PICTURES_LEFT_OUT]);
    assert_eq!(
        outside.lines("downloads"),
        [format!("url = \"{}\"", signed(ID))]
    );
}

#[test]
fn a_rendered_text_gh_cannot_give_fails_the_gather() {
    let harness = Harness::new();
    let outside = Outside::of(&harness);
    std::fs::remove_file(outside.dir.join("issue")).unwrap();
    let claim = harness.claim("mend the button");
    let mut store = harness.store();
    let refused = outside.gathers(
        &harness,
        &mut store,
        &claim,
        &[&format!("![]({})", uploaded(ID))],
    );
    assert!(
        matches!(&refused, Err(Stop::GatherFailed { name, .. }) if name == "pictures"),
        "{refused:?}"
    );
}

#[test]
fn a_picture_the_unit_was_added_with_is_gathered_and_kept_while_a_unit_names_it() {
    let harness = Harness::new();
    let outside = Outside::of(&harness);
    let given = lane::keep_picture(&harness.state_dir, PNG).unwrap();
    let unneeded = lane::keep_picture(&harness.state_dir, b"GIF89a nobody's").unwrap();
    let body = format!("Mend it.\n\n{}", lane::picture_link(&given, "too wide"));
    let mut store = harness.store();
    Tracker::new(&mut store)
        .add_unit(
            &NewUnit {
                title: "mend the button",
                body: &body,
                kind: "unit",
                ..NewUnit::default()
            },
            harness.clock.now(),
        )
        .unwrap();
    let claim = harness.claim_next("lane");
    let gathered = outside.gathers(&harness, &mut store, &claim, &[]).unwrap();
    assert_eq!(gathered.len(), 1, "{gathered:?}");
    assert_eq!(gathered[0].name(), "picture-1-too-wide.png");
    assert_eq!(read(&harness, &claim, &gathered[0]), PNG);
    assert_eq!(outside.lines("gh-calls"), [""; 0]);

    let kept = |name: &str| harness.state_dir.join(lane::PICTURES_DIR).join(name);
    let tidies = || {
        let mut store = harness.store();
        lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
        [kept(&given).exists(), kept(&unneeded).exists()]
    };
    let written = |hours_ago: i64| {
        let at = harness.clock.now() - SignedDuration::from_hours(hours_ago);
        for name in [&given, &unneeded] {
            std::fs::File::options()
                .write(true)
                .open(kept(name))
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + at.as_duration().unsigned_abs())
                .unwrap();
        }
    };
    written(23);
    assert_eq!(tidies(), [true, true], "a unit may be about to name it");
    written(25);
    assert_eq!(tidies(), [true, false]);
}
