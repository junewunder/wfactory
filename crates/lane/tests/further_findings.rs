#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::{Arc, Mutex};

use jiff::SignedDuration;
use lane::{Cx, Finding, FindingKind, ReviewAsk, Reviewed, Said, Submitted, Verdict, Workspace};
use support::{Harness, SessionPlan, ask, captured, greeting_checks, prompt_of, starts_of};

const WRONG_WORDS: &str = "greeting.txt says hello there; the unit asks for hello, world";
const NO_NEWLINE: &str = "greeting.txt ends without a newline";
const ONE_LANGUAGE: &str = "greeting.txt greets in one language only";

type Filed = Arc<Mutex<Vec<Vec<String>>>>;

fn review_ask(asks_what_else: bool) -> ReviewAsk {
    ReviewAsk {
        prompt: String::from("Review the greeting change against its unit."),
        read_first: Vec::new(),
        time_limit: SignedDuration::from_mins(10),
        worker: None,
        asks_what_else,
        another_approach: None,
    }
}

fn finding(kind: FindingKind, text: &str) -> Finding {
    Finding {
        kind,
        asked_before: false,
        finding: text.to_owned(),
    }
}

fn further(text: &str) -> Finding {
    finding(FindingKind::Further, text)
}

fn files_in(cx: &mut Cx<'_>, filed: &Filed) {
    let filed = filed.clone();
    cx.file_further_findings("further.md", move |findings, _| {
        filed.lock().unwrap().push(findings.to_vec());
        Ok(String::from("Later (#7)"))
    });
}

struct Round {
    writes: &'static str,
    review: Vec<SessionPlan>,
}

fn round(writes: &'static str, review: SessionPlan) -> Round {
    Round {
        writes,
        review: vec![review],
    }
}

fn passes() -> SessionPlan {
    SessionPlan::says(Submitted::Pass, "right")
}

fn asks_for(text: &str) -> Reviewed {
    Reviewed::Fix {
        findings: text.to_owned(),
    }
}

fn reviewed(
    harness: &Harness,
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    round: Round,
) -> (lane::Candidate, Reviewed) {
    harness.plan(SessionPlan::done(round.writes));
    let Said::Done { candidate, .. } = cx.session(workspace, &ask("fix it")).unwrap() else {
        panic!("not done");
    };
    let asks_what_else = round.review.len() > 1;
    for turn in round.review {
        harness.plan_review(turn);
    }
    let said = cx
        .review(workspace, &candidate, &review_ask(asks_what_else))
        .unwrap();
    (candidate, said)
}

fn answers(files: bool, rounds: Vec<Round>) -> (Harness, Vec<Reviewed>, Vec<Vec<String>>) {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let filed = Filed::default();
    if files {
        files_in(&mut cx, &filed);
    }
    let workspace = cx.workspace().unwrap();
    let said = rounds
        .into_iter()
        .map(|round| reviewed(&harness, &mut cx, &workspace, round).1)
        .collect();
    drop(cx);
    drop(store);
    let filed = filed.lock().unwrap().clone();
    (harness, said, filed)
}

fn first_round() -> Round {
    round("hello there", SessionPlan::finds(&[further(WRONG_WORDS)]))
}

#[test]
fn a_later_review_with_only_further_findings_passes_files_them_and_the_landing_counts_them() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let filed = Filed::default();
    let (landed, log) = captured(|| {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        let mut cx = Cx::new(&mut setup, &claim);
        files_in(&mut cx, &filed);
        let workspace = cx.workspace().unwrap();
        let (_, first) = reviewed(&harness, &mut cx, &workspace, first_round());
        assert_eq!(first, asks_for(WRONG_WORDS), "a first review holds it back");
        let only_further = SessionPlan::finds(&[further(NO_NEWLINE), further(ONE_LANGUAGE)]);
        let (candidate, second) = reviewed(
            &harness,
            &mut cx,
            &workspace,
            round("hello, world", only_further),
        );
        let Reviewed::Pass { report } = second else {
            panic!("{second:?}");
        };
        assert!(report.contains(NO_NEWLINE), "{report}");
        let checked = match cx
            .check(&workspace, &candidate, &greeting_checks())
            .unwrap()
        {
            Verdict::Pass(checked) => checked,
            other => panic!("{other:?}"),
        };
        cx.land(&workspace, checked, &[]).unwrap()
    });
    assert!(landed.is_ok(), "{landed:?}");
    assert_eq!(
        *filed.lock().unwrap(),
        [vec![NO_NEWLINE.to_owned(), ONE_LANGUAGE.to_owned()]]
    );
    let counted: Vec<[String; 4]> = log
        .named("review.sorted")
        .iter()
        .map(|fields| {
            ["round", "further", "held_back_for", "set_aside"].map(|name| fields[name].clone())
        })
        .collect();
    assert_eq!(
        counted,
        [["1", "1", "1", "0"], ["2", "2", "0", "2"]].map(|row| row.map(String::from))
    );
    assert_eq!(log.named("review.further_filed")[0]["filed"], "Later (#7)");
    assert_eq!(log.named("land.ended")[0]["further_findings"], "2");
}

#[test]
fn an_unmet_request_goes_back_without_the_further_findings_which_are_filed_once_it_passes() {
    let (harness, said, filed) = answers(
        true,
        vec![
            first_round(),
            round(
                "hello, all",
                SessionPlan::finds(&[
                    further(ONE_LANGUAGE),
                    finding(FindingKind::AskedFor, "it greets all, not the world"),
                ]),
            ),
            round("hello, world", passes()),
            round("hello, world!", passes()),
        ],
    );
    assert_eq!(said[1], asks_for("it greets all, not the world"));
    assert!(matches!(said[2], Reviewed::Pass { .. }), "{said:?}");
    assert_eq!(filed, [[ONE_LANGUAGE.to_owned()]], "filed once");
    let prompts: Vec<String> = starts_of(&harness, "claude")
        .iter()
        .map(prompt_of)
        .collect();
    let rule = "is the branch worse with this change than without it?";
    let told: Vec<bool> = [1, 3, 5]
        .map(|review| prompts[review].contains(rule))
        .to_vec();
    assert_eq!(told, [false, true, true], "{prompts:#?}");
    let (_, set_aside) = prompts[5].split_once("were set aside").unwrap();
    assert!(set_aside.contains(ONE_LANGUAGE), "{}", prompts[5]);
}

#[test]
fn a_finding_still_open_from_an_earlier_review_holds_the_change_back_whatever_its_kind() {
    let asked_before = Finding {
        asked_before: true,
        ..further("the words are still wrong")
    };
    for still_open in [asked_before, further(WRONG_WORDS)] {
        let (_, said, filed) = answers(
            true,
            vec![
                first_round(),
                round(
                    "hello again",
                    SessionPlan::finds(std::slice::from_ref(&still_open)),
                ),
            ],
        );
        assert_eq!(said[1], asks_for(&still_open.finding));
        assert_eq!(filed, Vec::<Vec<String>>::new());
    }
}

#[test]
fn with_nowhere_to_file_them_every_finding_of_every_review_holds_the_change_back() {
    let (harness, said, _) = answers(
        false,
        vec![
            first_round(),
            round("hello, world", SessionPlan::finds(&[further(NO_NEWLINE)])),
        ],
    );
    assert_eq!(said[1], asks_for(NO_NEWLINE));
    let last = prompt_of(starts_of(&harness, "claude").last().unwrap());
    assert!(!last.contains("What holds the change back now"), "{last}");
}

#[test]
fn what_else_belongs_to_the_review_it_continues() {
    let two_turns = |writes, first: Finding| Round {
        writes,
        review: vec![
            SessionPlan::finds(&[first]),
            SessionPlan::finds(&[further(ONE_LANGUAGE)]),
        ],
    };
    let (_, said, filed) = answers(
        true,
        vec![
            two_turns("hello there", further(WRONG_WORDS)),
            two_turns("hello all", finding(FindingKind::New, "it greets all")),
            round("hello, world", passes()),
        ],
    );
    assert_eq!(
        said[0],
        asks_for(&format!("{WRONG_WORDS}\n\n{ONE_LANGUAGE}"))
    );
    assert_eq!(
        said[1],
        asks_for(&format!("it greets all\n\n{ONE_LANGUAGE}")),
        "the first review asked for it in these words, so it is still open"
    );
    assert_eq!(filed, Vec::<Vec<String>>::new());

    let (_, said, filed) = answers(
        true,
        vec![
            first_round(),
            two_turns("hello all", finding(FindingKind::New, "it greets all")),
            round("hello, world", passes()),
        ],
    );
    assert_eq!(said[1], asks_for("it greets all"));
    assert_eq!(filed, [[ONE_LANGUAGE.to_owned()]]);
}
