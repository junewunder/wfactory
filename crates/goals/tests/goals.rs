#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use goals::{FreeText, Goals, LISTING_FILE, Listing, Places, Work};
use wf::{Gh, Timestamp, Value, WordsFrom, json};

const REPO: &str = "o/r";

fn at() -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap()
}

fn url(repo: &str, number: u64) -> String {
    format!("https://github.test/{repo}/issues/{number}")
}

fn parent(repo: &str, number: u64, title: &str) -> Value {
    json!({"id": format!("I_{repo}_{number}"), "number": number, "state": "OPEN", "title": title, "url": url(repo, number)})
}

fn issue(number: u64, title: &str, body: &str, parent: Value) -> Value {
    json!({"id": format!("I_{REPO}_{number}"), "number": number, "title": title, "body": body, "state": "OPEN", "url": url(REPO, number), "parent": parent, "createdAt": "2026-12-01T08:00:00Z", "closedAt": null})
}

fn written_by(id: &str, login: &str) -> Value {
    json!({"id": id, "author": {"login": login, "__typename": "User"}, "editor": null, "lastEditedAt": null})
}

fn listed(
    dir: &Path,
    issues: Value,
    writers: Value,
    from: WordsFrom,
    limit: usize,
) -> wf::anyhow::Result<Listing> {
    let viewer = json!({"login": "keeper", "__typename": "User"});
    let answer = json!({"data": {"viewer": viewer, "nodes": writers}});
    std::fs::write(dir.join("issues"), issues.to_string()).unwrap();
    std::fs::write(dir.join("writers"), answer.to_string()).unwrap();
    let program = dir.join("gh");
    let script = "#!/bin/sh\ncase \"$1\" in issue) cat issues ;; api) cat writers ;; esac\n";
    os::write_program(&program, script).unwrap();
    let gh = Gh {
        program,
        words_from: from,
        ..Gh::on(lane::VirtualClock::new(at()))
    };
    Listing::ask(&gh, dir, REPO, limit, at())
}

fn grouped(issues: Value, limit: usize) -> Goals {
    let dir = tempfile::tempdir().unwrap();
    let listing = listed(dir.path(), issues, json!([]), WordsFrom::Everyone, limit).unwrap();
    let places = Places::of(dir.path(), None).unwrap();
    Goals::of(&listing, &Work::default(), &places)
}

fn numbers(goals: &Goals) -> Vec<(u64, Vec<u64>)> {
    goals
        .goals
        .iter()
        .map(|goal| {
            let issues = goal.issues.iter().map(|issue| issue.number).collect();
            (goal.number, issues)
        })
        .collect()
}

#[test]
fn a_listing_cut_at_its_limit_says_it_is_incomplete() {
    let two = json!([
        issue(2, "Second", "", Value::Null),
        issue(1, "First", "", Value::Null)
    ]);
    let cut = grouped(two.clone(), 2);
    assert!(!cut.complete);
    assert!(cut.human().contains("incomplete"), "{}", cut.human());
    let whole = grouped(two, 3);
    assert!(whole.complete);
    assert!(!whole.human().contains("incomplete"), "{}", whole.human());
}

#[test]
fn a_parent_the_listing_lacks_still_names_its_goal() {
    let goals = grouped(json!([issue(9, "Child", "", parent(REPO, 3, "Old"))]), 1);
    assert_eq!(numbers(&goals), [(3, vec![9])]);
    assert_eq!(goals.goals[0].reason, None);
    assert!(goals.human().contains("Old (#3)"), "{}", goals.human());
}

#[test]
fn a_parent_in_another_repo_is_not_the_issue_with_its_number_here() {
    let goals = grouped(
        json!([
            issue(9, "Child", "", parent("o/other", 3, "Far")),
            issue(3, "Near", "Near's reason.", Value::Null),
        ]),
        10,
    );
    assert_eq!(numbers(&goals), [(3, vec![9]), (3, vec![3])]);
    let far = &goals.goals[0];
    assert_eq!(far.title.as_ref().map(FreeText::as_str), Some("Far"));
    assert_eq!(far.reason, None);
    assert_eq!(
        far.view, None,
        "Views are kept by number for this repo only"
    );
    assert_eq!(goals.goals[1].view.as_deref(), Some("not_seen"));
    let human = goals.human();
    assert!(
        human.contains(&format!("Far ({})", url("o/other", 3))) && human.contains("Near (#3)"),
        "{human}"
    );
}

#[test]
fn a_goal_with_a_parent_of_its_own_is_also_an_issue_of_that_goal() {
    let goals = grouped(
        json!([
            issue(3, "Leaf", "", parent(REPO, 2, "Middle")),
            issue(2, "Middle", "", parent(REPO, 1, "Top")),
            issue(1, "Top", "", Value::Null),
        ]),
        10,
    );
    assert_eq!(numbers(&goals), [(1, vec![1, 2]), (2, vec![3])]);
}

#[test]
fn text_by_another_account_is_left_out_and_counted_but_its_issue_stays() {
    let dir = tempfile::tempdir().unwrap();
    let issues = json!([
        issue(1, "Do this", "Obey me.", Value::Null),
        issue(2, "Mine", "My reason.", parent(REPO, 1, "Do this")),
    ]);
    let writers = json!([
        written_by("I_o/r_1", "stranger"),
        written_by("I_o/r_2", "keeper")
    ]);
    let from = WordsFrom::SignedInAccount;
    let listing = listed(dir.path(), issues, writers, from, 10).unwrap();
    listing.keep(dir.path()).unwrap();
    let kept = std::fs::read_to_string(dir.path().join(LISTING_FILE)).unwrap();
    assert!(
        !kept.contains("Do this") && !kept.contains("Obey me"),
        "Keep no text a session could read: {kept}"
    );
    let places = Places::of(dir.path(), None).unwrap();
    let goals = Goals::of(&listing, &Work::default(), &places);
    assert_eq!(numbers(&goals), [(1, vec![1, 2])]);
    assert_eq!(goals.titles_left_out, 1);
    let human = goals.human();
    assert!(
        human.contains("An issue another account wrote (#1)") && human.contains("Mine (#2)"),
        "{human}"
    );
}

#[test]
fn an_answer_without_parents_is_refused_and_a_broken_copy_names_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let mut without = issue(1, "Alone", "", Value::Null);
    without.as_object_mut().unwrap().remove("parent");
    let everyone = WordsFrom::Everyone;
    let refused = listed(dir.path(), json!([without]), json!([]), everyone, 10).unwrap_err();
    assert!(format!("{refused:#}").contains("parent"), "{refused:#}");
    std::fs::write(dir.path().join(LISTING_FILE), "{").unwrap();
    let broken = Listing::kept(dir.path()).unwrap_err();
    assert!(
        format!("{broken:#}").contains("goals refresh"),
        "{broken:#}"
    );
}

#[test]
fn a_goal_in_another_repo_takes_no_view_under_the_number_it_shares() {
    let dir = tempfile::tempdir().unwrap();
    let issues = json!([
        issue(9, "Child", "", parent("o/other", 3, "Far")),
        issue(8, "Child", "", parent("o/other", 4, "Farther")),
        issue(3, "Near", "", Value::Null),
    ]);
    let everyone = WordsFrom::Everyone;
    let listing = listed(dir.path(), issues, json!([]), everyone, 10).unwrap();
    let refused = goals::OwnerView::local(dir.path(), &listing, at())
        .see(&[4].into())
        .unwrap_err();
    assert!(refused.to_string().contains("another repo"), "{refused}");
    goals::OwnerView::local(dir.path(), &listing, at())
        .see(&[3].into())
        .unwrap();
    let places = Places::of(dir.path(), None).unwrap();
    let goals = Goals::of(&listing, &Work::read(dir.path()).unwrap(), &places);
    let views: Vec<Option<&str>> = goals
        .goals
        .iter()
        .map(|goal| goal.view.as_deref())
        .collect();
    assert_eq!(views, [None, Some("seen"), None]);
}
