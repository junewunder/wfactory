#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use lane::{AnswerPart, Error, GithubRead, WordsFrom, github_read};
use serde_json::{Value, json};
use support::fake_gh::FakeGh;
use support::{Harness, captured};

fn writers(harness: &Harness) -> FakeGh {
    FakeGh {
        words_from: WordsFrom::WhoCanPush,
        ..FakeGh::new(harness)
    }
}

fn written(fake: &FakeGh, id: &str, author: &str, association: &str, editor: Option<&str>) {
    let user = |login: &str| json!({"login": login, "__typename": "User"});
    let fields = json!({
        "author": user(author), "authorAssociation": association,
        "repository": {"nameWithOwner": "o/r"},
        "editor": editor.map(user), "lastEditedAt": editor.map(|_| "2026-01-01T00:00:00Z"),
    })
    .to_string();
    fake.written(id, &fields[1..fields.len() - 1]);
}

#[test]
fn two_hundred_comments_ask_once_per_account_and_the_next_read_sees_each_change() {
    let harness = Harness::new();
    let fake = writers(&harness);
    let gh = fake.shared();
    fake.gives_role("maintainer", "maintain", "maintain");
    fake.gives_role("member", "read", "read");
    let ids: Vec<_> = (0..200).map(|i| format!("IC_{i}")).collect();
    for (i, id) in ids.iter().enumerate() {
        let login = ["Maintainer", "member", "Partner", "PARTNER"][i % 4];
        written(&fake, id, login, "MEMBER", None);
    }
    let ids: Vec<_> = ids.iter().map(String::as_str).collect();
    for (i, role) in ["none", "write", "none"].into_iter().enumerate() {
        fake.gives_role("partner", role, role);
        let trusted = gh.trusted(&harness.root, &ids).unwrap();
        assert_eq!(fake.called("api repos/o/r/collaborators/"), (i + 1) * 3);
        assert!(trusted.comment("IC_0"));
        assert!(!trusted.comment("IC_1"), "read access overrides membership");
        for id in ["IC_2", "IC_199"] {
            assert_eq!(trusted.comment(id), role == "write", "{id} {role}");
        }
    }
}

#[test]
fn reviews_and_comments_count_and_omit_text_last_edited_by_a_reader() {
    let harness = Harness::new();
    let fake = writers(&harness);
    fake.gives_role("keeper", "write", "write");
    fake.gives_role("partner", "maintain", "maintain");
    fake.gives_role("reader", "read", "read");
    let pr = fake.opened("main", "A change");
    for (list, prefix) in [("reviews", "PRR"), ("comments", "IC")] {
        let entries = ["partner", "reader"].map(|editor| {
            let id = format!("{prefix}_{editor}");
            written(&fake, &id, "partner", "COLLABORATOR", Some(editor));
            json!({"id": id, "body": format!("{list} by {editor}"), "state": "COMMENTED"})
        });
        std::fs::write(fake.pr(pr).join(list), json!(entries).to_string()).unwrap();
    }
    let gh = fake.shared();
    let seen = gh.view(&harness.root, pr).unwrap();
    assert_eq!(seen.reviews.len(), 1);
    assert_eq!(seen.reviews[0].body, "reviews by partner");
    assert_eq!(seen.comments.len(), 1);
    assert_eq!(seen.comments[0].body, "comments by partner");
    let answer = github_read(&gh, &harness.root, GithubRead::Pr, pr).unwrap();
    let mut texts = Vec::new();
    let mut left = Value::Null;
    for part in answer.parts() {
        match part {
            AnswerPart::Own(words) => {
                left = serde_json::from_str::<Value>(words).unwrap()["leftOut"].take()
            }
            AnswerPart::Outside { text, .. } => texts.push(text.as_str()),
        }
    }
    assert_eq!(left, json!({"reviews": 1, "comments": 1}));
    assert!(texts.contains(&"reviews by partner") && texts.contains(&"comments by partner"));
    assert!(!texts.iter().any(|text| text.contains("reader")));
}

#[test]
fn only_an_unknown_permission_uses_the_authors_association_and_says_so() {
    let harness = Harness::new();
    let fake = writers(&harness);
    fake.viewer_has("READ");
    let gh = fake.shared();
    for association in ["OWNER", "MEMBER", "COLLABORATOR", "CONTRIBUTOR", "NONE"] {
        written(&fake, association, "partner", association, Some("Partner"));
    }
    written(&fake, "other", "partner", "MEMBER", Some("another"));
    written(&fake, "own", "keeper", "OWNER", None);
    fake.written("elsewhere", r#""author":{"login":"partner","__typename":"User"},"authorAssociation":"OWNER","repository":{"nameWithOwner":"partner/fork"},"editor":null,"lastEditedAt":null"#);
    let ids = [
        "OWNER",
        "MEMBER",
        "COLLABORATOR",
        "CONTRIBUTOR",
        "NONE",
        "other",
        "own",
        "elsewhere",
    ];
    let (trusted, log) = captured(|| gh.trusted(&harness.root, &ids).unwrap());
    for (index, id) in ids.iter().enumerate() {
        assert_eq!(trusted.comment(id), index < 3, "{id}");
    }
    assert!(
        fake.calls()
            .iter()
            .any(|call| call.contains("authorAssociation"))
    );
    let warnings = log.named("words.by_association");
    assert!(
        warnings
            .iter()
            .any(|event| event["login"] == "partner" && event["repo"] == "o/r"),
        "{warnings:?}"
    );
}

#[test]
fn both_the_original_and_the_triggering_actor_must_be_writers_to_read_a_log() {
    let harness = Harness::new();
    let fake = writers(&harness);
    let gh = fake.shared();
    let repo = json!({"full_name": "o/r"});
    let run = json!({
        "actor": {"login": "partner", "type": "User"},
        "triggering_actor": {"login": "other", "type": "User"},
        "repository": repo, "head_repository": repo,
    });
    std::fs::write(fake.state.join("run"), run.to_string()).unwrap();
    std::fs::write(fake.state.join("log"), "a failure").unwrap();
    for (actor, again, heard) in [
        ("write", "read", false),
        ("write", "admin", true),
        ("read", "admin", false),
    ] {
        fake.gives_role("partner", actor, actor);
        fake.gives_role("other", again, again);
        let answer = github_read(&gh, &harness.root, GithubRead::Job, 12);
        if heard {
            answer.unwrap();
        } else {
            assert!(matches!(answer, Err(Error::LogLeftOut { .. })));
        }
    }
    assert_eq!(fake.called("run view"), 1);
}
