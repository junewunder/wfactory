use wf::{FiledAs, Wished, json};

use super::{TITLE_LEFT_OUT, already_open, file};
use crate::intake::issues::Issues;
use crate::intake::issues::fake::{Fake, someones_issue};

const REPO: &str = "o/r";
const WORDS: &str = "  make the *door*  obvious pls \n\n\tcaf\u{e9}\n ";
const WISHED: Wished<'_> = Wished {
    title: "Make the door obvious",
    why: "Visitors leave before they find the door.",
    words: WORDS,
};

fn on<T>(fake: &Fake, asks: impl FnOnce(&Issues<'_>) -> T) -> T {
    asks(&Issues {
        gh: &fake.gh(),
        root: fake.root(),
        repo: REPO,
    })
}

fn item(number: u64, shown: &str) -> FiledAs {
    FiledAs {
        key: format!("github:{REPO}#{number}"),
        shown: shown.to_owned(),
    }
}

#[test]
fn a_wish_is_filed_in_the_persons_words_without_a_label_and_found_again_by_its_whole_text() {
    let fake = Fake::new();
    let before = on(&fake, |issues| already_open(issues, &WISHED)).unwrap();
    assert_eq!((before.this_wish, before.close), (None, Vec::new()));
    let filed = on(&fake, |issues| file(issues, &WISHED, fake.root())).unwrap();
    assert_eq!(filed, item(100, "Make the door obvious (#100)"));
    let made = &fake.held("issues")[0];
    let body = made["body"].as_str().unwrap();
    assert!(body.ends_with(&format!("\n\n{WORDS}")), "{body:?}");
    assert_eq!(made["labels"], json!([]));
    let after = on(&fake, |issues| already_open(issues, &WISHED)).unwrap();
    assert_eq!(after.this_wish, Some(filed.clone()));
    assert_eq!(after.close, [filed]);
    let other_words = Wished {
        words: "something else",
        ..WISHED
    };
    let other = on(&fake, |issues| already_open(issues, &other_words)).unwrap();
    assert_eq!(other.this_wish, None);
}

#[test]
fn close_open_issues_are_named_and_a_strangers_title_is_not_shown() {
    let fake = Fake::new();
    let titled = |number, by, title: &str, state: &str| {
        let mut issue = someones_issue(number, by, "Text.");
        issue["title"] = json!(title);
        issue["state"] = json!(state);
        issue
    };
    fake.holds(
        "issues",
        &json!([
            titled(3, "keeper", "make the door OBVIOUS", "open"),
            titled(4, "stranger", "The obvious door: make", "open"),
            titled(5, "keeper", "Make the door obvious", "closed"),
            titled(6, "keeper", "Paint the wall", "open"),
        ]),
    );
    let found = on(&fake, |issues| already_open(issues, &WISHED)).unwrap();
    assert_eq!(
        found.close,
        [
            item(3, "make the door OBVIOUS (#3)"),
            item(4, &format!("#4, {TITLE_LEFT_OUT}")),
        ]
    );
    assert_eq!(found.this_wish, None);
    assert!(fake.writes().is_empty());
}
