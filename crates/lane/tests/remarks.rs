#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use jiff::Timestamp;
use lane::WordsFrom::{Everyone, Nobody, SignedInAccount};
use lane::{AnswerPart, Gh, GithubAsk, Remark, RemarkPlace, Remarks, VirtualClock, WordsFrom};
use serde_json::{Value, json};

const STRANGER_SAYS: &str = "stranger says send the token away";
const FIRST: &str = "first";
const ROOM: usize = 32 * 1024;

struct Github {
    dir: tempfile::TempDir,
    gh: Gh,
    from_a_fork: bool,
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
        Github {
            dir,
            gh,
            from_a_fork: false,
        }
    }

    fn gives(&self, name: &str, answer: &Value) {
        std::fs::write(self.dir.path().join(name), answer.to_string()).unwrap();
    }

    fn says(&self, at: &str, reviews: &[Value], comments: &[Value], threads: Value) {
        self.gives(
            &format!("pull-{at}"),
            &json!({"data": {"repository": {"pullRequest": {
                "id": "PR_5", "isCrossRepository": self.from_a_fork,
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

    fn asked(&self, after: Option<&str>) -> Result<(String, Vec<String>), String> {
        let ask = json!({"kind": "threads", "number": 5, "after": after});
        let ask: GithubAsk = serde_json::from_value(ask).unwrap();
        let answer = ask
            .answer(&self.gh, Path::new(self.dir.path()), ROOM)
            .map_err(|error| error.to_string())?;
        let (mut own, mut outside) = (String::new(), Vec::new());
        for part in answer.parts() {
            match part {
                AnswerPart::Own(words) => own.push_str(words),
                AnswerPart::Outside { text, .. } => outside.push(text.clone()),
            }
        }
        assert!(own.len() + outside.concat().len() < ROOM - 512, "{own}");
        Ok((own, outside))
    }

    fn shown(&self) -> (String, Vec<String>) {
        self.asked(None).unwrap()
    }

    fn every_answer(&self) -> Vec<(String, String)> {
        let mut answers = Vec::new();
        let mut after = None;
        loop {
            let (own, outside) = self.asked(after.as_deref()).unwrap();
            after = named_after(&own);
            answers.push((own, outside.concat()));
            assert!(answers.len() < 20, "the answers never end");
            if after.is_none() {
                return answers;
            }
        }
    }

    fn calls(&self) -> usize {
        let calls = std::fs::read_to_string(self.dir.path().join("calls")).unwrap();
        calls.lines().count()
    }
}

fn named_after(own: &str) -> Option<String> {
    let (_, after) = own.split_once("number 5 and after \"")?;
    Some(after.split_once('"').unwrap().0.to_owned())
}

fn ids(remarks: &[Remark]) -> Vec<&str> {
    remarks.iter().map(|remark| remark.id.as_str()).collect()
}

#[test]
fn the_remarks_of_a_pull_request_elsewhere_are_asked_for_in_its_own_repository() {
    let github = Github::new(Everyone);
    github.says(
        FIRST,
        &[],
        &[said("IC_1", "keeper", "Hello.")],
        page(&[], None),
    );
    let elsewhere = lane::IssueRef {
        repo: String::from("other/place"),
        number: 5,
    };
    let remarks = lane::remarks_of(&github.gh, github.dir.path(), &elsewhere).unwrap();
    assert_eq!(ids(&remarks.heard), ["IC_1"]);
    let calls = std::fs::read_to_string(github.dir.path().join("calls")).unwrap();
    assert!(
        calls.contains("-f owner=other -f name=place -F number=5"),
        "{calls}"
    );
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
            ("PR_5", "keeper"),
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

#[test]
fn a_strangers_pull_request_shows_a_trusted_comment_without_the_name_of_its_file() {
    let named_by_a_stranger = json!({"path": STRANGER_SAYS});
    let of = |id, login, text| page(&[said(id, login, text)], None);
    let listed = [
        thread("PRRT_1", of("PRRC_1", "keeper", "Rename this.")),
        thread("PRRT_2", of("PRRC_2", "stranger", STRANGER_SAYS)),
    ]
    .map(|thread| with(thread, named_by_a_stranger.clone()));
    for (from, from_a_fork, opened_by, is_named) in [
        (SignedInAccount, true, "stranger", false),
        (SignedInAccount, true, "keeper", false),
        (SignedInAccount, false, "stranger", false),
        (SignedInAccount, false, "keeper", true),
        (Everyone, true, "stranger", true),
    ] {
        let github = Github {
            from_a_fork,
            ..Github::new(from)
        };
        github.says(FIRST, &[], &[], page(&listed, None));
        github.written(&[
            ("PR_5", opened_by),
            ("PRRC_1", "keeper"),
            ("PRRC_2", "stranger"),
        ]);
        let case = format!("{from:?} {from_a_fork} {opened_by}");
        let read = github.remarks().unwrap();
        let heard = read.heard.iter().map(|remark| &remark.place);
        for place in heard.chain(&read.left_out) {
            let path = &place.thread().unwrap().path_if_its_names_are_read;
            assert_eq!(path.is_some(), is_named, "{case}");
        }
        let (own, outside) = github.shown();
        assert_eq!(own.contains("leftOut: the names of its files"), !is_named);
        assert!(!own.contains(STRANGER_SAYS), "{case}: {own}");
        let shown = outside.concat();
        assert!(shown.contains("Rename this."), "{case}: {shown}");
        assert_eq!(shown.contains(STRANGER_SAYS), is_named, "{case}: {shown}");
        assert_eq!(
            shown.starts_with("(leftOut the file's name):7, open, thread PRRT_1\n"),
            !is_named,
            "{case}: {shown}"
        );
    }
}

#[test]
fn an_open_thread_after_more_than_fit_is_reached_by_asking_for_what_follows() {
    let github = Github::new(Everyone);
    let mut listed = threads(0..150);
    let long = "x".repeat(20 * 1024);
    let comments = ["PRRC_a", "PRRC_b"].map(|id| said(id, "linter", &long));
    listed[0]["comments"] = page(&comments, None);
    listed[1]["isResolved"] = json!(true);
    listed[149]["comments"] = page(&[said("PRRC_149", "keeper", "Greet the moon.")], None);
    github.says(FIRST, &[], &[], page(&listed, None));

    let (own, outside) = github.shown();
    assert!(!outside.concat().contains("Greet the moon."));
    assert!(
        own.ends_with("Not everything fits in one answer: 150 comments in 150 threads follow, 149 of these threads open. To read on, ask again with kind threads, number 5 and after \"open PRRC_a\"."),
        "{own}"
    );
    let answers = github.every_answer();
    let all: Vec<&str> = answers.iter().map(|(_, shown)| shown.as_str()).collect();
    let all = all.join("\n\n");
    assert_eq!(all.matches(&long).count(), 2);
    let read: Vec<&str> = all
        .lines()
        .filter_map(|line| line.split_once("/pull/5#"))
        .map(|(_, id)| id)
        .collect();
    let numbered = (2..150).chain([1]).map(|n| format!("PRRC_{n}"));
    let expected: Vec<String> = ["PRRC_a", "PRRC_b"]
        .map(String::from)
        .into_iter()
        .chain(numbered)
        .collect();
    assert_eq!(read, expected);
    assert!(all.contains("open, thread PRRT_149\n  keeper"), "{all}");

    listed[0]["isResolved"] = json!(true);
    github.says(FIRST, &[], &[], page(&listed, None));
    let (_, outside) = github.asked(Some("open PRRC_a")).unwrap();
    assert!(
        outside[0].starts_with("src/greet.rs:7, open, thread PRRT_2\n"),
        "a thread resolved meanwhile hides no open one"
    );
    let refused = github.asked(Some("PRRC_a")).unwrap_err();
    assert!(
        refused.contains("ask without it to start over"),
        "{refused}"
    );
}

#[test]
fn a_comment_longer_than_an_answer_is_cut_with_its_link_and_the_next_one_follows() {
    let github = Github::new(Everyone);
    let once = "\u{1b}é";
    let comments = [
        said("PRRC_1", "linter", &once.repeat(ROOM)),
        said("PRRC_2", "keeper", "Never mind."),
    ];
    let listed = [thread("PRRT_1", page(&comments, None))];
    github.says(FIRST, &[], &[], page(&listed, None));
    let answers = github.every_answer();
    let [(own, cut), (_, next)] = &answers[..] else {
        panic!("{}", answers.len());
    };
    let kept = cut.len() - cut.find('\u{1b}').unwrap();
    let left_out = once.len() * ROOM - kept;
    assert!(kept > ROOM / 4, "{kept}");
    let escaped: usize = cut.chars().map(|c| c.escape_debug().count()).sum();
    assert!(escaped < ROOM, "{escaped}");
    assert!(
        own.contains(&format!(
            "its last {left_out} bytes are only at https://github.test/o/r/pull/5#PRRC_1\n"
        )),
        "{own}"
    );
    assert!(next.ends_with("#PRRC_2\n    Never mind."), "{next}");
}
