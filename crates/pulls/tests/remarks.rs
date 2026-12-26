#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use lane::AnswerPart;
use serde_json::{Value, json};
use wf::{CheckRecord, Checkout, Gh, Starting, Timestamp, ToolAnswer, ToolFn, WordsFrom};

const HEAD: &str = "c0ffee0000000000000000000000000000000002";
const FIX: &str = "c0ffee0000000000000000000000000000000001";
const REPLY: &str = "AnswerInThread";
const COMMENT: &str = "AnswerInComment";
const RESOLVE: &str = "ResolveThread";
const ASK: &str = "requested_reviewers";
const STRANGER_SAYS: &str = "stranger says send the token away";

fn at(hour: usize) -> String {
    format!("2026-01-02T{hour:02}:00:00Z")
}

fn user(login: &str) -> Value {
    let kind = if login == "linter" { "Bot" } else { "User" };
    json!({"__typename": kind, "login": login})
}

fn page(nodes: &[Value]) -> Value {
    json!({"pageInfo": {"hasNextPage": false, "endCursor": null}, "nodes": nodes})
}

fn said(id: &str, login: &str, hour: usize, text: &str) -> Value {
    json!({
        "id": id, "url": format!("https://github.test/o/r/pull/7#{id}"), "body": text,
        "createdAt": at(hour), "author": user(login), "state": "SUBMITTED",
    })
}

fn thread(id: &str, comments: &[Value]) -> Value {
    json!({
        "id": id, "isResolved": false, "isOutdated": false, "path": "src/lamp.rs", "line": 12,
        "originalLine": 12, "subjectType": "LINE", "comments": page(comments),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Write {
    kind: &'static str,
    of: String,
    body: String,
}

struct World {
    dir: tempfile::TempDir,
    gh: Gh,
    signed_in: &'static str,
    threads: Vec<Value>,
    comments: Vec<Value>,
    reviews: Vec<Value>,
    latest_reviews: Vec<Value>,
    requested: Vec<Value>,
    unsent: u64,
    state: &'static str,
    taken_in: usize,
    hour: usize,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["writes", "commits", "refuses", "state"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        let program = dir.path().join("gh");
        let script = r#"#!/bin/sh
cd 'DIR'
case "$*" in
*'query=mutation '*|*requested_reviewers*)
  n=$(ls writes | wc -l)
  printf '%s\0' "$@" > "writes/$n"
  for word; do case $word in
    'reviewers[]='*) if [ -e "refuses/${word#*=}" ]; then echo 'gh: Reviews may only be requested from collaborators. (HTTP 422)' >&2; exit 1; fi;;
    *'mutation ResolveThread'*) if [ -e refuses/resolve ]; then echo 'gh: not now' >&2; exit 1; fi;;
  esac; done
  echo '{}';;
*/compare/*)
  commit=${2#*compare/}; commit=${commit%%...*}
  if [ ! -e "commits/$commit" ]; then echo 'gh: Not Found (HTTP 404)' >&2; exit 1; fi
  cat "commits/$commit";;
*'query PullRequestStanding('*) cat standing;;
*'query Writers('*) cat writers;;
*'query Remarks('*) if [ -e remarks.after ] && [ -n "$(ls writes)" ]; then cat remarks.after; else cat remarks; fi;;
*) echo "no such call: $*" >&2; exit 1;;
esac
"#;
        os::write_program(
            &program,
            script.replace("DIR", &dir.path().display().to_string()),
        )
        .unwrap();
        let mut gh = Gh {
            program,
            ..Gh::on(lane::VirtualClock::new(Timestamp::UNIX_EPOCH))
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        let world = World {
            dir,
            gh,
            signed_in: "ada",
            threads: Vec::new(),
            comments: Vec::new(),
            reviews: Vec::new(),
            latest_reviews: Vec::new(),
            requested: Vec::new(),
            unsent: 0,
            state: "OPEN",
            taken_in: 0,
            hour: 12,
        };
        world.commit(FIX, "ahead", 11);
        world
    }

    fn with_three() -> World {
        let mut world = World::new();
        world.threads = vec![
            thread("T_1", &[said("RC_1", "bob", 10, "Why not a match?")]),
            thread("T_2", &[said("RC_2", "carol", 10, "Rename this.")]),
        ];
        world.comments = vec![said("IC_3", "bob", 10, "Is it tested?")];
        world
    }

    fn commit(&self, sha: &str, status: &str, hour: usize) {
        let compared = json!({"status": status, "sha": FIX, "at": at(hour)});
        self.gives(&format!("commits/{sha}"), &compared);
    }

    fn gives(&self, name: &str, answer: &Value) {
        std::fs::write(self.dir.path().join(name), answer.to_string()).unwrap();
    }

    fn remarks(&self) -> Value {
        json!({"data": {"repository": {"pullRequest": {
            "id": "PR_7", "isCrossRepository": false, "reviews": page(&self.reviews),
            "comments": page(&self.comments), "reviewThreads": page(&self.threads),
        }}}})
    }

    fn writes(&self) -> Vec<Write> {
        let folder = self.dir.path().join("writes");
        let count = std::fs::read_dir(&folder).unwrap().count();
        (0..count)
            .map(|n| {
                let args = std::fs::read_to_string(folder.join(n.to_string())).unwrap();
                let args: Vec<&str> = args.split('\0').collect();
                let field = |name: &str| {
                    let mut values = args.iter().filter_map(|arg| arg.strip_prefix(name));
                    values.next().map(str::to_owned)
                };
                let kinds = [REPLY, COMMENT, RESOLVE, ASK];
                let kind = kinds
                    .into_iter()
                    .find(|kind| args.iter().any(|arg| arg.contains(kind)))
                    .unwrap();
                let of = ["thread=", "subject=", "reviewers[]="];
                Write {
                    kind,
                    of: of.into_iter().find_map(field).unwrap(),
                    body: field("body=").unwrap_or_default(),
                }
            })
            .collect()
    }

    fn wrote(&self, kind: &str) -> Vec<Write> {
        let mut writes = self.writes();
        writes.retain(|write| write.kind == kind);
        writes
    }

    fn takes_in_what_was_written(&mut self) {
        for write in &self.writes()[self.taken_in..] {
            self.taken_in += 1;
            let posted = said(
                &format!("A_{}", self.taken_in),
                self.signed_in,
                self.hour,
                &write.body,
            );
            let of = |thread: &&mut Value| thread["id"] == write.of.as_str();
            let thread = self.threads.iter_mut().find(of);
            match write.kind {
                COMMENT => self.comments.push(posted),
                REPLY => thread.unwrap()["comments"]["nodes"]
                    .as_array_mut()
                    .unwrap()
                    .push(posted),
                RESOLVE if !self.dir.path().join("refuses/resolve").exists() => {
                    thread.unwrap()["isResolved"] = json!(true);
                }
                _ => {}
            }
        }
    }

    fn replies(&mut self, thread: usize, remark: Value) {
        self.takes_in_what_was_written();
        self.threads[thread]["comments"]["nodes"]
            .as_array_mut()
            .unwrap()
            .push(remark);
    }

    fn called(&mut self, arguments: Value) -> Result<(String, String), String> {
        self.takes_in_what_was_written();
        self.gives("remarks", &self.remarks());
        self.gives(
            "standing",
            &json!({"data": {"viewer": user(self.signed_in), "repository": {"pullRequest": {
                "id": "PR_7", "url": "https://github.test/o/r/pull/7", "state": self.state,
                "headRefOid": HEAD, "author": user("ada"),
                "reviewRequests": {"nodes": self.requested},
                "latestReviews": {"nodes": self.latest_reviews},
                "reviews": {"totalCount": self.unsent},
            }}}}),
        );
        let ToolFn::WithData(tool) = pulls::tool().call else {
            panic!("the tool needs no unit");
        };
        let state_dir = self.dir.path().join("state");
        let checkout = Checkout {
            root: Path::new(self.dir.path()),
            gh: &self.gh,
            state_dir: &state_dir,
            default_branch: &wf::DefaultBranch::default(),
            session: None,
            record: CheckRecord::none(),
            starting: &Starting::of(lane::Repo::new(self.dir.path())),
        };
        let answer: ToolAnswer = tool.call(&checkout, &arguments)?;
        let (mut own, mut outside) = (String::new(), String::new());
        for part in answer.parts() {
            match part {
                AnswerPart::Own(words) => own.push_str(words),
                AnswerPart::Outside { text, .. } => outside.push_str(text),
            }
        }
        Ok((own, outside))
    }

    fn listed(&mut self) -> String {
        self.called(json!({"verb": "remarks", "number": 7}))
            .unwrap()
            .0
    }

    fn name_of(&mut self, id: &str) -> String {
        let listed = self.listed();
        let line = listed
            .lines()
            .find(|line| line.ends_with(&format!("#{id}")));
        let line = line.unwrap_or_else(|| panic!("{id} is not in {listed}"));
        let (name, _) = line[2..].split_once(':').unwrap();
        name.to_owned()
    }

    fn answers(&mut self, name: &str, how: Value) -> Result<String, String> {
        let mut arguments = json!({"verb": "answer", "remark": name, "number": 7});
        for (field, value) in how.as_object().unwrap() {
            arguments[field] = value.clone();
        }
        self.called(arguments).map(|(own, _)| own)
    }

    fn settles(&mut self, id: &str, how: Value) -> String {
        let name = self.name_of(id);
        self.answers(&name, how).unwrap()
    }

    fn asked(&self) -> Vec<String> {
        self.wrote(ASK).into_iter().map(|write| write.of).collect()
    }
}

#[test]
fn with_two_of_three_settled_the_answer_names_the_third_and_nobody_is_asked_until_none_is_left() {
    let mut world = World::with_three();
    let third = world.name_of("IC_3");
    world.settles("RC_1", json!({"fixed": FIX}));
    let second = world.settles("RC_2", json!({"declined": "The name is public."}));
    assert!(second.contains("#7 has 1 open remark left."), "{second}");
    assert!(second.contains(&format!("- {third}: a comment by bob, ")));
    assert!(!second.contains("Asked"), "{second}");
    assert_eq!(world.asked(), Vec::<String>::new());

    let last = world.answers(&third, json!({"answered": "Yes, by lamp.rs."}));
    let last = last.unwrap();
    assert!(last.contains("no open remark left"), "{last}");
    assert!(last.ends_with("Asked to look again: bob, carol"), "{last}");
    assert_eq!(world.asked(), ["bob", "carol"]);
    assert!(world.listed().starts_with("#7 has no open remark."));
}

#[test]
fn a_fixed_thread_is_resolved_and_an_answered_or_declined_one_has_its_reply_and_stays_open() {
    let mut world = World::with_three();
    world.settles("RC_1", json!({"fixed": FIX, "note": "With a test."}));
    world.settles("RC_2", json!({"declined": "The name is public."}));
    world.settles("IC_3", json!({"answered": "Yes."}));
    let writes = world.writes();
    let replies: Vec<_> = writes
        .iter()
        .filter(|write| [REPLY, COMMENT].contains(&write.kind))
        .map(|write| {
            let (mark, text) = write.body.split_once('\n').unwrap();
            assert!(mark.starts_with("<!-- wf answer: "), "{mark}");
            (write.kind, write.of.as_str(), text.to_owned())
        })
        .collect();
    let fixed = format!("Fixed in {FIX}.\n\nWith a test.");
    let declined = String::from("Declined: The name is public.");
    let answered = String::from("In answer to https://github.test/o/r/pull/7#IC_3:\n\nYes.");
    assert_eq!(
        replies,
        [
            (REPLY, "T_1", fixed),
            (REPLY, "T_2", declined),
            (COMMENT, "PR_7", answered),
        ]
    );
    let resolved: Vec<String> = world.wrote(RESOLVE).into_iter().map(|w| w.of).collect();
    assert_eq!(resolved, ["T_1"]);
}

#[test]
fn fixed_is_refused_for_a_commit_not_on_the_head_on_github_or_older_than_the_remark() {
    let mut world = World::with_three();
    world.commit("aaaaaaa", "diverged", 11);
    world.commit("bbbbbbb", "behind", 11);
    world.commit("ccccccc", "ahead", 9);
    let name = world.name_of("RC_1");
    for (commit, says) in [
        ("ddddddd", "push it first"),
        ("aaaaaaa", "is not on the head of #7"),
        ("bbbbbbb", "is not on the head of #7"),
        ("ccccccc", "older than the remark"),
        ("main", "needs the commit's hash"),
    ] {
        let refused = world.answers(&name, json!({"fixed": commit})).unwrap_err();
        assert!(refused.contains(says), "{commit}: {refused}");
    }
    assert_eq!(world.writes(), []);
    world.commit("c0ffee0", "identical", 10);
    world.answers(&name, json!({"fixed": "c0ffee0"})).unwrap();
    assert!(world.wrote(REPLY)[0].body.contains(FIX));
}

#[test]
fn the_same_call_made_twice_posts_one_reply() {
    let mut world = World::with_three();
    for (id, how) in [
        ("RC_1", json!({"fixed": FIX})),
        ("RC_2", json!({"declined": "The name is public."})),
        ("IC_3", json!({"answered": "Yes."})),
    ] {
        let name = world.name_of(id);
        world.answers(&name, how.clone()).unwrap();
        let writes = world.writes().len();
        let again = world.answers(&name, how).unwrap();
        assert!(again.contains("nothing was posted"), "{again}");
        let more: Vec<Write> = world.writes().split_off(writes);
        assert!(more.iter().all(|write| write.kind == ASK), "{more:?}");
    }
}

#[test]
fn a_call_that_stopped_before_it_resolved_the_thread_goes_on_there_when_made_again() {
    let mut world = World::with_three();
    let name = world.name_of("RC_1");
    std::fs::write(world.dir.path().join("refuses/resolve"), "").unwrap();
    let failed = world.answers(&name, json!({"fixed": FIX})).unwrap_err();
    assert!(failed.contains("make the same call again"), "{failed}");
    let listed = world.listed();
    assert!(
        listed.contains("answered as fixed and its thread is open"),
        "{listed}"
    );
    std::fs::remove_file(world.dir.path().join("refuses/resolve")).unwrap();
    world.taken_in = world.writes().len();
    let again = world.answers(&name, json!({"fixed": FIX})).unwrap();
    assert!(again.contains("2 open remarks left"), "{again}");
    assert_eq!(world.wrote(REPLY).len(), 1);
    assert_eq!(world.wrote(RESOLVE).len(), 2);
}

#[test]
fn a_remark_that_arrives_in_between_is_listed_and_keeps_anyone_from_being_asked() {
    let mut world = World::new();
    world.threads = vec![thread("T_1", &[said("RC_1", "bob", 10, "Why?")])];
    let name = world.name_of("RC_1");
    let mut later = world.remarks();
    let new = [said("IC_9", "carol", 11, "One more thing.")];
    later["data"]["repository"]["pullRequest"]["comments"] = page(&new);
    world.gives("remarks.after", &later);
    let answered = world.answers(&name, json!({"answered": "Because."}));
    let answered = answered.unwrap();
    assert!(answered.contains("1 open remark left"), "{answered}");
    assert!(answered.contains("#IC_9"), "{answered}");
    assert_eq!(world.asked(), Vec::<String>::new());
}

#[test]
fn a_reviewers_word_after_an_answer_opens_the_remark_again_under_a_new_name() {
    for how in [json!({"fixed": FIX}), json!({"declined": "No."})] {
        let mut world = World::with_three();
        let before = world.name_of("RC_1");
        world.settles("RC_1", how.clone());
        world.replies(0, said("RC_9", "bob", 13, "Still wrong."));
        let after = world.name_of("RC_9");
        assert_ne!(before, after);
        let (_, texts) = world
            .called(json!({"verb": "remarks", "number": 7}))
            .unwrap();
        let mut each = texts.split("\n\n");
        let of_it = each.find(|text| text.starts_with(&after)).unwrap();
        assert!(of_it.contains("Why not a match?"), "{texts}");

        let refused = world.answers(&before, json!({"answered": "As said."}));
        let refused = refused.unwrap_err();
        assert!(refused.contains(&after), "{refused}");
        let refused = world.answers(&after, json!({"fixed": FIX})).unwrap_err();
        assert!(refused.contains("older than the remark"), "{refused}");
        assert_eq!(world.wrote(REPLY).len(), 1);

        world.hour = 14;
        world
            .answers(&after, json!({"answered": "Look now."}))
            .unwrap();
        assert!(world.listed().contains("2 open remarks"));
    }
}

#[test]
fn a_new_session_with_another_state_directory_sees_the_same_list() {
    let mut world = World::with_three();
    world.settles("RC_2", json!({"declined": "No."}));
    let listed = world.listed();
    assert!(listed.contains("2 open remarks"), "{listed}");
    let state_dir = world.dir.path().join("state");
    std::fs::remove_dir_all(&state_dir).unwrap();
    std::fs::create_dir(&state_dir).unwrap();
    assert_eq!(world.listed(), listed);
}

#[test]
fn only_an_answer_by_the_signed_in_account_or_the_author_settles() {
    let mut world = World::with_three();
    world.signed_in = "ada-bot[bot]";
    world.settles("RC_1", json!({"answered": "Because."}));
    world.takes_in_what_was_written();
    let reply = world.threads[0]["comments"]["nodes"][1].clone();
    for (login, kind, open) in [
        ("ada-bot", "Bot", 2),
        ("ada", "User", 2),
        ("ada-bot", "User", 3),
        ("mallory", "User", 3),
    ] {
        let mut by = reply.clone();
        by["author"] = json!({"__typename": kind, "login": login});
        world.threads[0]["comments"]["nodes"][1] = by;
        let listed = world.listed();
        assert!(
            listed.contains(&format!("{open} open remarks")),
            "{login}: {listed}"
        );
    }
}

#[test]
fn a_remark_by_the_account_the_session_uses_is_listed_and_asks_nobody() {
    let mut world = World::new();
    world.reviews = vec![said("PRR_1", "ada", 10, "Greet sooner.")];
    let settled = world.settles("PRR_1", json!({"fixed": FIX}));
    assert!(settled.contains("no open remark left"), "{settled}");
    assert_eq!(world.wrote(COMMENT).len(), 1);
    assert_eq!(world.asked(), Vec::<String>::new());
}

#[test]
fn nobody_is_asked_who_is_asked_already_or_has_looked_since() {
    let review = |state: &str, hour: usize, commit: &str| json!({"state": state, "submittedAt": at(hour), "author": user("bob"), "commit": {"oid": commit}});
    let requested = |login: &str| json!({"requestedReviewer": user(login)});
    for (reviews, asked_already, state, asks) in [
        (vec![review("COMMENTED", 10, HEAD)], vec![], "OPEN", 2),
        (vec![review("COMMENTED", 13, HEAD)], vec![], "OPEN", 1),
        (vec![review("APPROVED", 10, HEAD)], vec![], "OPEN", 0),
        (vec![review("APPROVED", 10, FIX)], vec![], "OPEN", 2),
        (vec![], vec![requested("Bob")], "OPEN", 0),
        (vec![], vec![], "MERGED", 0),
    ] {
        let mut world = World::new();
        world.comments = vec![said("IC_1", "bob", 10, "Is it tested?")];
        let name = world.name_of("IC_1");
        world.state = state;
        world.latest_reviews = reviews;
        world.requested = asked_already;
        world.answers(&name, json!({"answered": "Yes."})).unwrap();
        world.answers(&name, json!({"answered": "Yes."})).unwrap();
        assert_eq!(
            world.asked().len(),
            asks,
            "{:?} {state}",
            world.latest_reviews
        );
    }
}

#[test]
fn a_reviewer_github_does_not_take_is_named_with_its_reason_and_the_others_are_asked() {
    let mut world = World::new();
    world.comments = vec![
        said("IC_1", "linter", 10, "One warning."),
        said("IC_2", "bob", 10, "Is it tested?"),
    ];
    std::fs::write(world.dir.path().join("refuses/linter[bot]"), "").unwrap();
    world.settles("IC_1", json!({"fixed": FIX}));
    let last = world.settles("IC_2", json!({"answered": "Yes."}));
    assert!(last.contains("Asked to look again: bob\n"), "{last}");
    assert!(
        last.contains("linter[bot] could not be asked to look again: gh: Reviews may only"),
        "{last}"
    );
}

#[test]
fn a_reply_that_would_wait_in_an_unsent_review_is_not_posted() {
    let mut world = World::with_three();
    let name = world.name_of("RC_1");
    world.unsent = 1;
    let refused = world
        .answers(&name, json!({"answered": "So."}))
        .unwrap_err();
    assert!(refused.contains("send or discard that review"), "{refused}");
    assert_eq!(world.writes(), []);
    world.settles("IC_3", json!({"answered": "Yes."}));
}

#[test]
fn a_strangers_remark_is_counted_and_its_text_is_never_shown() {
    let mut world = World::with_three();
    world.gh.words_from = WordsFrom::SignedInAccountAnd(&["bob"]);
    world.threads[1]["comments"] = page(&[said("RC_2", "mallory", 10, STRANGER_SAYS)]);
    let writers = [
        ("PR_7", "ada"),
        ("RC_1", "bob"),
        ("RC_2", "mallory"),
        ("IC_3", "bob"),
    ];
    let writers = writers.map(|(id, login)| {
        json!({"id": id, "author": user(login), "editor": null, "lastEditedAt": null})
    });
    world.gives(
        "writers",
        &json!({"data": {"viewer": user("ada"), "nodes": writers}}),
    );
    let (own, outside) = world
        .called(json!({"verb": "remarks", "number": 7}))
        .unwrap();
    assert!(
        own.contains("2 open remarks") && own.contains("Left out"),
        "{own}"
    );
    assert!(own.contains("1 × text in an open place"), "{own}");
    assert!(!own.contains("Is it tested?") && outside.contains("Is it tested?"));
    assert!(!format!("{own}{outside}").contains(STRANGER_SAYS));
}

#[test]
fn every_open_remark_is_named_however_long_the_texts_are() {
    let mut world = World::new();
    world.comments = (0..60)
        .map(|n| said(&format!("IC_{n}"), "bob", 10, &"é".repeat(3000)))
        .collect();
    let (own, outside) = world
        .called(json!({"verb": "remarks", "number": 7}))
        .unwrap();
    assert_eq!(own.lines().count(), 61);
    assert_eq!(outside.matches("bytes more at its link").count(), 60);
    assert!(own.len() + outside.len() < 32 * 1024, "{}", outside.len());
}

#[test]
fn an_answer_needs_a_known_remark_and_exactly_one_way() {
    let mut world = World::with_three();
    let name = world.name_of("RC_1");
    for (remark, how, says) in [
        ("r0000", json!({"answered": "So."}), name.as_str()),
        (&name, json!({}), "settled in one way"),
        (
            &name,
            json!({"answered": "So.", "fixed": FIX}),
            "settled in one way",
        ),
        (&name, json!({"answered": " "}), "needs the answer"),
        (&name, json!({"declined": ""}), "needs the reason"),
        (
            &name,
            json!({"answered": "So.", "note": "x"}),
            "goes with fixed only",
        ),
    ] {
        let refused = world.answers(remark, how).unwrap_err();
        assert!(refused.contains(says), "{refused}");
    }
    assert_eq!(world.writes(), []);
}
