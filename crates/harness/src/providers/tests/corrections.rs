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
    goals::OwnerView::local(state_dir, &listing(WORKED), at())
        .correct(goal, &also, remark, MistakeName::InUse)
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
    std::fs::create_dir_all(&work_tree).unwrap();
    let open = crate::corrections::open_for(&work_tree, &gh, &at.repo, &issue).unwrap();
    (!open.is_empty()).then(|| serde_json::from_str(&open).unwrap())
}

fn correction(of: u64, extended_from: Option<u64>) -> Value {
    json!({
        "by": "owner",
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
            "open_corrections": [correction(WORKED, None)],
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
            "open_corrections": [correction(WORKED, Some(WORKED))],
        }))
    );
}

#[test]
fn a_correction_is_handed_to_no_one_once_its_goal_is_seen() {
    let factory = of_goal(WORKED);
    corrects(&factory, WORKED, &[]);
    assert!(open_for(&factory).is_some());
    let state_dir = &factory.harness.state_dir;
    goals::OwnerView::local(state_dir, &listing(WORKED), at())
        .see(&[WORKED].into())
        .unwrap();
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
    goals::OwnerView::local(&alone.harness.state_dir, &listed, at())
        .correct(42, &none, remark, MistakeName::InUse)
        .unwrap();
    assert_eq!(open_for(&alone).unwrap()["goal"], json!(42));

    let elsewhere = with_parent(
        &json!({"id": "I_far", "number": WORKED, "state": "OPEN", "title": title(WORKED), "url": format!("https://github.test/o/far/issues/{WORKED}")}),
    );
    corrects(&elsewhere, WORKED, &[]);
    assert_eq!(open_for(&elsewhere), None);
}

fn only_the_signed_in_account(factory: &Factory, stranger: &str) {
    let written = factory.gh_state.join("written");
    std::fs::create_dir_all(&written).unwrap();
    for id in [
        "I_40", "I_41", "I_42", "I_43", "I_44", "I_45", "IC_1", "IC_2",
    ] {
        let by = if id == stranger { "stranger" } else { "keeper" };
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
}

#[test]
fn a_goal_another_account_wrote_still_hands_over_the_owners_correction() {
    let factory = of_goal(WORKED);
    only_the_signed_in_account(&factory, "I_40");
    corrects(&factory, WORKED, &[]);
    listing(WORKED).keep(&factory.harness.state_dir).unwrap();
    let handed = open_for(&factory).unwrap();
    assert_eq!(
        handed["open_corrections"],
        json!([correction(WORKED, None)])
    );
}

fn permission(factory: &Factory, login: &str, permission: &str) {
    let accounts = factory.gh_state.join("accounts");
    std::fs::create_dir_all(&accounts).unwrap();
    let role = json!({"permission": permission, "role_name": permission});
    std::fs::write(accounts.join(login), role.to_string()).unwrap();
}

#[test]
fn two_stores_share_only_approved_corrections_and_close_them_without_sharing_seen() {
    let factory = of_goal(WORKED);
    let first = tempfile::tempdir().unwrap();
    let second = &factory.harness.state_dir;
    let gh = GIVEN.with_borrow(|given| given.clone().unwrap().0);
    let root = &factory.harness.root;
    let listed = listing(WORKED);
    let writer = goals::OwnerView::local(first.path(), &listed, at()).on_github(&gh, root);
    let reader = goals::OwnerView::local(second, &listed, at()).on_github(&gh, root);
    permission(&factory, "keeper", "write");
    permission(&factory, "visitor", "read");
    reader.see(&[WORKED].into()).unwrap();
    corrects(&factory, WORKED, &[]);
    let quoted = r#"<!-- wf goal correction: {"id":"00000000-0000-0000-0000-000000000001","goal":50,"mistake":"another"} -->"#;
    let words = format!("On café menus\n\n**Wanted**\n\n{quoted}\n\n**Correction closed**");
    let remark = Remark {
        misunderstood: words.clone(),
        wanted: Some(quoted.to_owned()),
        issue: Some(42),
        mistake: Some("wrong-reader".to_owned()),
    };
    let posted = writer
        .correct(WORKED, &[OTHER].into(), remark, MistakeName::MayBeNew)
        .unwrap();
    let id = posted.recorded.id.unwrap();
    let path = factory.gh_state.join("issue-api/comments");
    let comments = || serde_json::from_slice::<Vec<Value>>(&std::fs::read(&path).unwrap()).unwrap();
    let mut all = comments();
    assert_eq!(
        all.len(),
        2,
        "share on each goal without uploading old corrections"
    );
    assert_eq!(all[0][0], "issues/40/comments");
    assert_eq!(all[1][0], "issues/50/comments");
    let body = all[0][1].as_str().unwrap().to_owned();
    assert!(body.contains(&words) && body.contains(&id) && body.contains("wrong-reader"));
    let visitor = json!({"login": "visitor", "__typename": "User"});
    let fake = body.replace("menus", "traps");
    all.insert(0, json!([all[0][0], fake, {"author": visitor}]));
    all.insert(0, json!([all[0][0], fake, {"editor": visitor}]));
    all.insert(0, json!([all[0][0], all[3][1]]));
    std::fs::write(&path, serde_json::to_vec(&all).unwrap()).unwrap();
    let from_first = |goal| goals::open_corrections(first.path(), &gh, root, "o/r", goal).unwrap();
    assert_eq!(
        from_first(WORKED).len(),
        1,
        "join the local and posted copy by id"
    );
    let shared = json!({
        "id": id, "by": "keeper", "at": "2026-12-02T08:00:00Z",
        "misunderstood": words, "wanted": quoted, "issue": 42,
        "mistake": "wrong-reader", "extended_from": null
    });
    assert_eq!(
        handed(&factory).unwrap()["open_corrections"],
        json!([correction(WORKED, None), shared])
    );
    let closed = reader.see(&[WORKED].into()).unwrap();
    assert_eq!(closed[0].closed.len(), 2);
    let edited = comments();
    assert_eq!(edited[..3], all[..3], "leave copies and other goals alone");
    assert!(
        edited[3][1]
            .as_str()
            .unwrap()
            .contains("**Correction closed**\n\n**Misunderstood**")
    );
    assert!(
        from_first(WORKED).is_empty(),
        "a local copy must not reopen a shared correction"
    );
    assert_eq!(from_first(OTHER)[0].recorded.extended_from, Some(WORKED));
    assert!(!writer.see(&[WORKED].into()).unwrap()[0].already);
}

#[test]
fn only_a_copy_by_an_untrusted_writer_counts_as_left_out_of_the_assignment() {
    let factory = with_parent(&Value::Null);
    only_the_signed_in_account(&factory, "IC_1");
    let gh = GIVEN.with_borrow(|given| given.clone().unwrap().0);
    let at = IssueRef {
        repo: "o/r".into(),
        number: 42,
    };
    let mut issue = raw_answer(&[]);
    issue["parent"] = Value::Null;
    let mark =
        r#"<!-- wf goal correction: {"id":"00000000-0000-0000-0000-000000000001","goal":42} -->"#;
    let mut copy = issue["comments"][0].clone();
    let mut original = issue["comments"][1].clone();
    for status in ["", "**Correction closed**\r\n\r\n"] {
        let body = format!("{mark}\r\n\r\n{status}**Misunderstood**\r\n\r\nToo loud");
        original["body"] = json!(body);
        copy["body"] = json!(body);
        for (comments, left_out) in [(json!([original]), 0), (json!([original, copy]), 1)] {
            issue["comments"] = comments;
            std::fs::write(
                factory.harness.dir.path().join("issue.json"),
                issue.to_string(),
            )
            .unwrap();
            let assignment = crate::read_issue(&gh, &factory.harness.root, &at).unwrap();
            assert!(
                assignment.comments.is_empty(),
                "never bypass the correction check through assignment comments"
            );
            assert_eq!(
                assignment.comments_left_out, left_out,
                "count only untrusted writers, even for closed corrections"
            );
        }
    }
}

#[test]
fn another_factory_reads_and_closes_a_correction_edited_on_github_by_an_approver() {
    let factory = of_goal(WORKED);
    let first = tempfile::tempdir().unwrap();
    let gh = GIVEN.with_borrow(|given| given.clone().unwrap().0);
    let root = &factory.harness.root;
    let listed = listing(WORKED);
    permission(&factory, "keeper", "write");
    permission(&factory, "partner", "write");
    let remark = Remark {
        misunderstood: "On cafe menus".into(),
        wanted: Some("Greet the readers".into()),
        issue: None,
        mistake: None,
    };
    goals::OwnerView::local(first.path(), &listed, at())
        .on_github(&gh, root)
        .correct(WORKED, &BTreeSet::new(), remark, MistakeName::InUse)
        .unwrap();
    let path = factory.gh_state.join("issue-api/comments");
    let posted: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let edited = posted[0][1]
        .as_str()
        .unwrap()
        .replace("cafe", "café")
        .replace('\n', "\r\n");
    let editor = json!({"editor": {"login": "partner", "__typename": "User"}, "lastEditedAt": "2026-12-03T08:00:00Z"});
    let comments = json!([[posted[0][0], edited, editor]]);
    std::fs::write(&path, comments.to_string()).unwrap();
    let open = open_for(&factory).unwrap();
    let shared = &open["open_corrections"][0];
    assert_eq!(shared["misunderstood"], "On café menus");
    assert_eq!(shared["wanted"], "Greet the readers");
    let closed = goals::OwnerView::local(&factory.harness.state_dir, &listed, at())
        .on_github(&gh, root)
        .see(&[WORKED].into())
        .unwrap();
    assert_eq!(closed[0].closed.len(), 1);
    assert!(
        goals::open_corrections(first.path(), &gh, root, "o/r", WORKED)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_broken_correction_by_an_approver_stops_gathering_and_names_the_comment() {
    let mark = r#"<!-- wf goal correction: {"id":"00000000-0000-0000-0000-000000000001","goal":40,"wanted_after_bytes":4} -->"#;
    for words in [
        "\r\nToo loud",
        "\n\n**Misunderstood**\n\nToo loud\n\n**Wanted**\n\n**Wanted**\n\nA written greeting",
    ] {
        let factory = of_goal(WORKED);
        permission(&factory, "keeper", "write");
        let api = factory.gh_state.join("issue-api");
        std::fs::create_dir_all(&api).unwrap();
        let comments = json!([["issues/40/comments", format!("{mark}{words}")]]);
        std::fs::write(api.join("comments"), comments.to_string()).unwrap();
        let settled = factory.work();
        assert!(
            matches!(&settled[0].ended, Err(wf::Stop::GatherFailed { name, why, .. }) if name == GATHERED && why.contains("issues/40#issuecomment-1")),
            "{settled:?}"
        );
        assert!(factory.asked().is_empty());
    }
}

#[test]
fn incomplete_github_pages_fail_gathering_even_with_a_local_correction() {
    let factory = of_goal(WORKED);
    corrects(&factory, WORKED, &[]);
    let api = factory.gh_state.join("issue-api");
    std::fs::create_dir_all(&api).unwrap();
    std::fs::write(api.join("omit_last_page"), "").unwrap();
    let settled = factory.work();
    assert!(
        matches!(&settled[0].ended, Err(wf::Stop::GatherFailed { name, .. }) if name == GATHERED),
        "{settled:?}"
    );
    assert!(factory.asked().is_empty());
}
