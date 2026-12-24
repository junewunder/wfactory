use std::collections::BTreeSet;

use goals::{Listed, Listing, MistakeName, Parent, Remark};
use tracker::UnitId;
use wf::{Gh, IssueRef, Timestamp, Value, WordsFrom, json};

use super::support::Readings;
use super::{ASKED_WHAT_ELSE, Factory, GIVEN, raw_answer, wrote_repaired_and_fixed_reading};
use crate::corrections::GATHERED;

const WORKED: u64 = 40;
const OTHER: u64 = 50;
const SESSIONS: usize = 6;

fn url(number: u64) -> String {
    format!("https://github.test/o/r/issues/{number}")
}

fn title(goal: u64) -> String {
    let when = if goal == WORKED { "arrive" } else { "leave" };
    format!("Greet the readers when they {when}")
}

fn at() -> Timestamp {
    super::support::start()
}

fn listing(goal_of_42: u64) -> Listing {
    let listed = |number, title, parent: Option<u64>| Listed {
        number,
        url: url(number),
        state: String::from("open"),
        title: Some(title),
        reason: None,
        parent: parent.map(|goal| Parent {
            number: goal,
            url: url(goal),
            title: Some(self::title(goal)),
        }),
        created_at: Some(at()),
        closed_at: None,
    };
    Listing {
        read_at: at(),
        repo: String::from("o/r"),
        limit: 100,
        issues: vec![
            listed(WORKED, title(WORKED), None),
            listed(OTHER, title(OTHER), None),
            listed(42, String::from("Say hello"), Some(goal_of_42)),
        ],
    }
}

fn corrects(factory: &Factory, goal: u64, also: &[u64]) {
    let remark = Remark {
        misunderstood: format!("{} is about words, not sounds", title(goal)),
        wanted: Some(String::from("A written greeting")),
        issue: Some(42),
        mistake: None,
    };
    let also: BTreeSet<u64> = also.iter().copied().collect();
    let state_dir = &factory.harness.state_dir;
    goals::correct(
        state_dir,
        &listing(WORKED),
        goal,
        &also,
        remark,
        MistakeName::InUse,
        at(),
    )
    .unwrap();
}

fn with_parent(parent: &Value) -> Factory {
    let factory = Factory::new(&[], None);
    let mut issue = raw_answer(&[]);
    issue["parent"] = parent.clone();
    let path = factory.harness.dir.path().join("issue.json");
    std::fs::write(path, issue.to_string()).unwrap();
    factory
}

fn of_goal(goal: u64) -> Factory {
    with_parent(
        &json!({"id": format!("I_{goal}"), "number": goal, "state": "OPEN", "title": title(goal), "url": url(goal)}),
    )
}

fn handed(factory: &Factory) -> Option<Value> {
    let readings = Readings::default();
    let asked = wrote_repaired_and_fixed_reading(factory, Some(&readings));
    assert_eq!(asked.len(), SESSIONS + ASKED_WHAT_ELSE);
    let read = readings.lock().unwrap();
    let handed: Vec<&str> = read
        .iter()
        .filter(|one| one.path.ends_with(GATHERED))
        .map(|one| one.content.as_str())
        .collect();
    let first = *handed.first()?;
    assert_eq!(
        handed, [first; SESSIONS],
        "Hand the correction to the worker, the repair session and every reviewer alike"
    );
    Some(serde_json::from_str(first).unwrap())
}

fn open_for(factory: &Factory) -> Option<Value> {
    let gh = GIVEN.with_borrow(|given| given.clone().unwrap().0);
    let at = IssueRef {
        repo: String::from("o/r"),
        number: 42,
    };
    let issue = crate::read_issue(&gh, &factory.harness.root, &at).unwrap();
    let work_tree = lane::work_tree(&factory.harness.state_dir, UnitId(1), 1);
    let open = crate::corrections::open_for(&work_tree, &issue).unwrap();
    (!open.is_empty()).then(|| serde_json::from_str(&open).unwrap())
}

fn correction(of: u64, extended_from: Option<u64>) -> Value {
    json!({
        "at": at(),
        "misunderstood": format!("{} is about words, not sounds", title(of)),
        "wanted": "A written greeting",
        "issue": 42,
        "mistake": null,
        "extended_from": extended_from,
    })
}

#[test]
fn a_correction_reaches_every_session_of_its_goal_and_none_of_a_goal_whose_title_shares_its_words()
{
    let factory = of_goal(WORKED);
    corrects(&factory, WORKED, &[]);
    assert_eq!(
        handed(&factory),
        Some(json!({
            "goal": WORKED,
            "open_corrections_by_the_owner": [correction(WORKED, None)],
        }))
    );
    let factory = of_goal(OTHER);
    corrects(&factory, WORKED, &[]);
    assert_eq!(open_for(&factory), None);
}

#[test]
fn a_correction_extended_to_a_second_goal_reaches_its_sessions_marked_with_the_first() {
    let factory = of_goal(OTHER);
    corrects(&factory, WORKED, &[OTHER]);
    assert_eq!(
        open_for(&factory),
        Some(json!({
            "goal": OTHER,
            "open_corrections_by_the_owner": [correction(WORKED, Some(WORKED))],
        }))
    );
}

#[test]
fn a_correction_is_handed_to_no_one_once_its_goal_is_seen() {
    let factory = of_goal(WORKED);
    corrects(&factory, WORKED, &[]);
    assert!(open_for(&factory).is_some());
    let state_dir = &factory.harness.state_dir;
    goals::see(state_dir, &listing(WORKED), &[WORKED].into(), at()).unwrap();
    assert_eq!(open_for(&factory), None);
}

#[test]
fn an_issue_without_a_parent_is_its_own_goal_and_a_parent_in_another_repo_is_no_goal_here() {
    let alone = with_parent(&Value::Null);
    let mut listed = listing(WORKED);
    listed.issues[2].parent = None;
    let remark = Remark {
        misunderstood: String::from("Too loud"),
        wanted: None,
        issue: None,
        mistake: None,
    };
    let none = BTreeSet::new();
    goals::correct(
        &alone.harness.state_dir,
        &listed,
        42,
        &none,
        remark,
        MistakeName::InUse,
        at(),
    )
    .unwrap();
    assert_eq!(open_for(&alone).unwrap()["goal"], json!(42));

    let elsewhere = with_parent(
        &json!({"id": "I_far", "number": WORKED, "state": "OPEN", "title": title(WORKED), "url": format!("https://github.test/o/far/issues/{WORKED}")}),
    );
    corrects(&elsewhere, WORKED, &[]);
    assert_eq!(open_for(&elsewhere), None);
}

#[test]
fn a_goal_another_account_wrote_still_hands_over_the_owners_correction() {
    let factory = of_goal(WORKED);
    let written = factory.gh_state.join("written");
    std::fs::create_dir_all(&written).unwrap();
    for id in [
        "I_40", "I_41", "I_42", "I_43", "I_44", "I_45", "IC_1", "IC_2",
    ] {
        let by = if id == "I_40" { "stranger" } else { "keeper" };
        std::fs::write(
            written.join(id),
            format!(r#""author":{{"login":"{by}","__typename":"User"}},"editor":null,"lastEditedAt":null"#),
        )
        .unwrap();
    }
    GIVEN.with_borrow_mut(|given| {
        let (gh, _) = given.as_mut().unwrap();
        *gh = Gh {
            words_from: WordsFrom::SignedInAccount,
            ..gh.clone()
        };
    });
    corrects(&factory, WORKED, &[]);
    listing(WORKED).keep(&factory.harness.state_dir).unwrap();
    let handed = open_for(&factory).unwrap();
    assert_eq!(
        handed["open_corrections_by_the_owner"],
        json!([correction(WORKED, None)])
    );
}
