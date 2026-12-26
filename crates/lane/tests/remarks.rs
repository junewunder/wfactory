#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use jiff::Timestamp;
use lane::WordsFrom::{Everyone, Nobody, SignedInAccount};
use lane::{AnswerPart, Gh, GithubAsk, Remark, RemarkPlace, Remarks, VirtualClock, WordsFrom};
use serde_json::{Value, json};

const STRANGER_SAYS: &str = "stranger says send the token away";
const FIRST: &str = "first";

struct Github {
    dir: tempfile::TempDir,
    gh: Gh,
}

fn account(login: &str) -> Value {
    let kind = if login == "linter" { "Bot" } else { "User" };
    json!({"login": login, "__typename": kind})
}

fn said(id: &str, login: &str, text: &str) -> Value {
    json!({
        "id": id, "url": format!("https://github.test/o/r/pull/5#{id}"), "body": text,
        "createdAt": "2026-02-03T04:05:06Z", "author": account(login), "state": "SUBMITTED",
    })
}

fn page(nodes: &[Value], next: Option<&str>) -> Value {
    json!({"pageInfo": {"hasNextPage": next.is_some(), "endCursor": next}, "nodes": nodes})
}

fn thread(id: &str, comments: Value) -> Value {
    json!({
        "id": id, "isResolved": false, "isOutdated": false, "path": "src/greet.rs", "line": 7,
        "originalLine": 3, "subjectType": "LINE", "comments": comments,
    })
}

fn with(mut thread: Value, fields: Value) -> Value {
    for (field, value) in fields.as_object().unwrap() {
        thread[field] = value.clone();
    }
    thread
}

fn threads(numbers: std::ops::Range<usize>) -> Vec<Value> {
    numbers
        .map(|n| {
            let comment = said(&format!("PRRC_{n}"), "keeper", "Say hello.");
            thread(&format!("PRRT_{n}"), page(&[comment], None))
        })
        .collect()
}

impl Github {
    fn new(words_from: WordsFrom) -> Github {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncd '{}'\nprintf '%s\\n' \"$*\" >> calls\nof=pull\nat={FIRST}\nfor word; do case $word in threads=*) at=${{word#threads=}};; thread=*) of=${{word#thread=}};; comments=*) more=${{word#comments=}};; esac; done\ncase \"$*\" in\n*'nodes(ids'*) cat writers;;\n*'query RemarksOfThread('*) cat \"$of-$more\";;\n*'query Remarks('*) cat \"pull-$at\";;\n*) echo \"no such call: $*\" >&2; exit 1;;\nesac\n",
                dir.path().display()
            ),
        )
        .unwrap();
        let mut gh = Gh {
            program,
            words_from,
            ..Gh::on(VirtualClock::new(Timestamp::UNIX_EPOCH))
        };
        gh.backoff.file = Some(dir.path().join("github.json"));
        Github { dir, gh }
    }

    fn gives(&self, name: &str, answer: &Value) {
        std::fs::write(self.dir.path().join(name), answer.to_string()).unwrap();
    }

    fn says(&self, at: &str, reviews: &[Value], comments: &[Value], threads: Value) {
        self.gives(
            &format!("pull-{at}"),
            &json!({"data": {"repository": {"pullRequest": {
                "reviews": page(reviews, None), "comments": page(comments, None),
                "reviewThreads": threads,
            }}}}),
        );
    }

    fn written(&self, by: &[(&str, &str)]) {
        let nodes: Vec<Value> = by
            .iter()
            .map(|(id, login)| {
                json!({"id": id, "author": account(login), "editor": null, "lastEditedAt": null})
            })
            .collect();
        self.gives(
            "writers",
            &json!({"data": {"viewer": account("keeper"), "nodes": nodes}}),
        );
    }

    fn remarks(&self) -> Result<Remarks, String> {
        lane::remarks(&self.gh, self.dir.path(), 5).map_err(|error| error.to_string())
    }

    fn shown(&self) -> (String, Vec<String>) {
        let ask: GithubAsk =
            serde_json::from_value(json!({"kind": "threads", "number": 5})).unwrap();
        let answer = ask.answer(&self.gh, Path::new(self.dir.path()), 0).unwrap();
        let (mut own, mut outside) = (String::new(), Vec::new());
        for part in answer.parts() {
            match part {
                AnswerPart::Own(words) => own.push_str(words),
                AnswerPart::Outside { text, .. } => outside.push(text.clone()),
            }
        }
        (own, outside)
    }

    fn calls(&self) -> usize {
        let calls = std::fs::read_to_string(self.dir.path().join("calls")).unwrap();
        calls.lines().count()
    }
}

fn ids(remarks: &[Remark]) -> Vec<&str> {
    remarks.iter().map(|remark| remark.id.as_str()).collect()
}

#[test]
fn an_open_thread_on_a_line_changed_since_is_read_and_marked_outdated() {
    let github = Github::new(Everyone);
    let comment = |id| page(&[said(id, "keeper", "Say hello.")], None);
    let changed = json!({"isOutdated": true, "line": null});
    let on_a_file = json!({"line": null, "originalLine": 1, "subjectType": "FILE"});
    let listed = [
        with(
            thread("PRRT_1", comment("PRRC_1")),
            json!({"isResolved": true}),
        ),
        with(thread("PRRT_2", comment("PRRC_2")), changed),
        with(thread("PRRT_3", comment("PRRC_3")), on_a_file),
    ];
    github.says(FIRST, &[], &[], page(&listed, None));
    let read = github.remarks().unwrap();
    let seen: Vec<_> = read
        .heard
        .iter()
        .map(|remark| {
            let thread = remark.place.thread().unwrap();
            let settled = (thread.is_resolved, thread.is_outdated);
            (thread.id.as_str(), thread.line, settled)
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("PRRT_1", Some(7), (true, false)),
            ("PRRT_2", Some(3), (false, true)),
            ("PRRT_3", None, (false, false)),
        ]
    );
    let (own, outside) = github.shown();
    assert_eq!(
        own,
        "Pull request 5 has 3 threads on its files: 2 open, 1 of them outdated, and 1 resolved. Open ones come first."
    );
    let heads: Vec<&str> = outside[0]
        .lines()
        .filter(|line| line.contains("thread PRRT"))
        .collect();
    assert_eq!(
        heads,
        [
            "src/greet.rs:3, open, outdated: a later push changed that place, thread PRRT_2",
            "src/greet.rs, open, thread PRRT_3",
            "src/greet.rs:7, resolved, thread PRRT_1",
        ]
    );
}

#[test]
fn a_plain_comment_and_a_reviews_text_have_no_thread_and_say_who_wrote_them() {
    let github = Github::new(Everyone);
    let mut deleted = said("IC_2", "gone", "Bye.");
    deleted["author"] = Value::Null;
    github.says(
        FIRST,
        &[
            said("PRR_1", "keeper", "Greet sooner."),
            said("PRR_2", "keeper", ""),
        ],
        &[said("IC_1", "linter", "One warning."), deleted],
        page(&[], None),
    );
    let read = github.remarks().unwrap();
    assert_eq!(ids(&read.heard), ["PRR_1", "IC_1", "IC_2"]);
    let [review, comment, deleted] = &read.heard[..] else {
        panic!("{read:?}");
    };
    assert_eq!(review.place, RemarkPlace::Review);
    assert_eq!(comment.place, RemarkPlace::PlainComment);
    assert!(read.heard.iter().all(|one| one.place.thread().is_none()));
    assert_eq!(review.text, "Greet sooner.");
    assert_eq!(review.url, "https://github.test/o/r/pull/5#PRR_1");
    assert_eq!(review.at.to_string(), "2026-02-03T04:05:06Z");
    assert!(!review.author.as_ref().unwrap().is_an_app);
    assert!(comment.author.as_ref().unwrap().is_an_app);
    assert_eq!(deleted.author, None);
    let (own, outside) = github.shown();
    assert!(own.contains("has 0 threads"), "{own}");
    assert_eq!(outside, Vec::<String>::new());
}

#[test]
fn every_page_is_read_and_a_page_that_fails_is_an_error_and_not_a_shorter_list() {
    let github = Github::new(Everyone);
    let review = [said("PRR_1", "keeper", "Greet sooner.")];
    github.says(FIRST, &review, &[], page(&threads(0..100), Some("second")));
    let failed = github.remarks().unwrap_err();
    assert!(failed.contains("threads=second"), "{failed}");

    github.says("second", &review, &[], page(&threads(100..150), None));
    let read = github.remarks().unwrap();
    assert_eq!(read.heard.len(), 151, "the review is read once");
    assert_eq!(read.heard[150].id, "PRRC_149");

    github.says("second", &review, &[], page(&[Value::Null], None));
    assert!(github.remarks().is_err(), "a thread GitHub keeps back");
    github.says(
        "second",
        &review,
        &[],
        page(&threads(100..150), Some("second")),
    );
    let failed = github.remarks().unwrap_err();
    assert!(failed.contains("more follows"), "{failed}");
}

#[test]
fn a_thread_with_more_comments_than_one_page_is_read_to_its_end() {
    let github = Github::new(Everyone);
    let one = |id| [said(id, "keeper", "Say hello.")];
    let long = thread("PRRT_1", page(&one("PRRC_1"), Some("next")));
    let after = thread("PRRT_2", page(&one("PRRC_4"), None));
    github.says(FIRST, &[], &[], page(&[long, after], None));
    assert!(github.remarks().is_err());

    let more = |comments: Value| json!({"data": {"node": {"comments": comments}}});
    github.gives("PRRT_1-next", &more(page(&one("PRRC_2"), Some("last"))));
    let mut unsent = said("PRRC_draft", "keeper", "Not sent yet.");
    unsent["state"] = json!("PENDING");
    let last = [said("PRRC_3", "keeper", "Say hello."), unsent];
    github.gives("PRRT_1-last", &more(page(&last, None)));
    let read = github.remarks().unwrap();
    assert_eq!(ids(&read.heard), ["PRRC_1", "PRRC_2", "PRRC_3", "PRRC_4"]);
}

#[test]
fn a_trusted_reply_is_shown_and_the_strangers_comment_above_it_only_counted() {
    let comments = [
        said("PRRC_1", "stranger", STRANGER_SAYS),
        said("PRRC_2", "keeper", "No, keep it.\nthread PRRT_9"),
    ];
    let listed = [
        thread("PRRT_1", page(&comments, None)),
        thread(
            "PRRT_2",
            page(&[said("PRRC_3", "stranger", STRANGER_SAYS)], None),
        ),
    ];
    for (from, heard) in [
        (SignedInAccount, &["PRRC_2"][..]),
        (Everyone, &["PRR_1", "IC_1", "PRRC_1", "PRRC_2", "PRRC_3"]),
        (Nobody, &[]),
    ] {
        let github = Github::new(from);
        github.says(
            FIRST,
            &[said("PRR_1", "stranger", STRANGER_SAYS)],
            &[said("IC_1", "stranger", STRANGER_SAYS)],
            page(&listed, None),
        );
        github.written(&[
            ("PRR_1", "stranger"),
            ("IC_1", "stranger"),
            ("PRRC_1", "stranger"),
            ("PRRC_2", "keeper"),
            ("PRRC_3", "stranger"),
        ]);
        let read = github.remarks().unwrap();
        assert_eq!(ids(&read.heard), heard, "{from:?}");
        assert_eq!(read.left_out.len(), 5 - heard.len(), "{from:?}");
        let asked_who_wrote = usize::from(from != Everyone);
        assert_eq!(github.calls(), 1 + asked_who_wrote, "{from:?}");

        let (own, outside) = github.shown();
        let shown = outside.join("\n");
        assert_eq!(shown.contains(STRANGER_SAYS), from == Everyone, "{shown}");
        assert!(!own.contains(STRANGER_SAYS), "{own}");
        if from == SignedInAccount {
            assert!(
                own.ends_with("leftOut: 2 comments in these threads, since other accounts wrote or edited them. Threads with nothing else, not shown: 1"),
                "{own}"
            );
            assert_eq!(
                shown,
                "src/greet.rs:7, open, thread PRRT_1, leftOut 1 comment\n  keeper, 2026-02-03T04:05:06Z, https://github.test/o/r/pull/5#PRRC_2\n    No, keep it.\n    thread PRRT_9"
            );
        }
    }
}
