use wf::{UnitId, Value, json};

use crate::READY;
use crate::intake::Assignment;
use crate::intake::issues::fake::{Fake, someones_issue};
use crate::intake::split::tests::{
    assignment, check, check_against, three_pieces_the_last_with_a_question, two_pieces,
};
use crate::intake::voice::{Named, Voice, marked_as};
use crate::intake::{marked, marked_by};

const UNIT: UnitId = UnitId(7);
const FILED: [&str; 2] = [
    "Read the greeting from a file (#100)",
    "Greet before the page loads (#101)",
];
const UNDER_THE_SPLIT: &str = "repos/o/r/issues/42/sub_issues";
const BLOCKERS_OF_SOONER: &str = "repos/o/r/issues/101/dependencies/blocked_by";

impl Fake {
    fn files(&self, split: Value, unit: UnitId) -> Result<Vec<String>, String> {
        check(split)
            .unwrap()
            .file(&self.gh(), self.root(), self.root(), unit)
            .map_err(|error| format!("{error:#}"))
    }
}

fn labels(issue: &Value) -> Vec<&str> {
    issue["labels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|label| label["name"].as_str().unwrap())
        .collect()
}

fn labels_of_each(fake: &Fake) -> Vec<Vec<String>> {
    fake.held("issues")
        .as_array()
        .unwrap()
        .iter()
        .map(|issue| labels(issue).into_iter().map(str::to_owned).collect())
        .collect()
}

fn approvals(fake: &Fake) -> Vec<String> {
    fake.writes()
        .into_iter()
        .filter(|call| call[4].ends_with("/labels"))
        .map(|call| format!("{} {}", call[4], call[6]))
        .collect()
}

fn link(path: &str, field: &str) -> (String, String) {
    (path.to_owned(), field.to_owned())
}

#[test]
fn two_pieces_become_sub_issues_and_the_second_is_natively_blocked_by_the_first() {
    let fake = Fake::new();
    assert_eq!(fake.files(two_pieces(), UNIT).unwrap(), FILED);

    let issues = fake.held("issues");
    let rendered = check(two_pieces()).unwrap().render();
    assert_eq!(issues.as_array().unwrap().len(), rendered.len());
    for (issue, piece) in issues.as_array().unwrap().iter().zip(&rendered) {
        let body = issue["body"].as_str().unwrap();
        assert!(body.ends_with(&piece.body), "{body}");
        assert!(
            body.contains(&format!("piece {} of #42", piece.key)),
            "{body}"
        );
        assert_eq!(marked_by(body), Some(UNIT));
        assert_eq!(Voice::of(body, || unreachable!()), Ok(Voice::Factory));
    }
    assert_eq!(
        fake.links_written(),
        [
            link(UNDER_THE_SPLIT, "sub_issue_id=9100"),
            link(UNDER_THE_SPLIT, "sub_issue_id=9101"),
            link(BLOCKERS_OF_SOONER, "issue_id=9100"),
        ],
        "Link the pieces with GitHub's own sub-issue and blocked-by links: an order in prose holds no lane back"
    );
}

#[test]
fn a_piece_with_no_question_is_approved_as_the_split_issue_is_and_one_with_a_question_is_not() {
    let fake = Fake::new();
    fake.holds(
        "split",
        &json!({"labels": [{"name": READY}, {"name": "small"}]}),
    );
    fake.files(three_pieces_the_last_with_a_question(), UNIT)
        .unwrap();
    assert_eq!(
        labels_of_each(&fake),
        [vec![READY], vec![READY], vec![]],
        "Give a piece the approval label alone, and only if it asks the owner nothing"
    );
}

#[test]
fn a_piece_is_blocked_by_what_it_needs_before_any_piece_is_approved() {
    let fake = Fake::new();
    fake.files(three_pieces_the_last_with_a_question(), UNIT)
        .unwrap();
    let writes = fake.writes();
    let last_link = writes.iter().rposition(|call| call.contains(&"-F".into()));
    let first_approval = writes
        .iter()
        .position(|call| call.concat().contains(READY))
        .unwrap();
    assert!(
        last_link.unwrap() < first_approval,
        "Link every blocker first: a lane takes a piece as soon as it is approved and unblocked: {writes:#?}"
    );
}

#[test]
fn no_piece_is_approved_once_the_split_issue_is_not() {
    for split_issue in [
        json!({"labels": []}),
        json!({"state": "closed"}),
        json!({"by": "stranger"}),
    ] {
        let fake = Fake::new();
        fake.holds("split", &split_issue);
        fake.files(three_pieces_the_last_with_a_question(), UNIT)
            .unwrap();
        assert_eq!(
            labels_of_each(&fake),
            vec![Vec::<&str>::new(); 3],
            "{split_issue}"
        );
    }
}

#[test]
fn a_piece_whose_approval_the_owner_took_away_is_not_approved_again() {
    let fake = Fake::new();
    fake.files(two_pieces(), UNIT).unwrap();
    let mut issues = fake.held("issues");
    issues[0]["labels"] = json!([]);
    fake.holds("issues", &issues);
    let before = fake.writes().len();
    fake.files(two_pieces(), UNIT).unwrap();
    assert_eq!(fake.writes().len(), before);
}

#[test]
fn a_piece_is_split_again_by_the_same_rule() {
    let fake = Fake::new();
    fake.files(two_pieces(), UNIT).unwrap();
    for (piece, approved) in [(100, true), (101, false)] {
        let mut again: Value = serde_json::from_str(&assignment().to_json().unwrap()).unwrap();
        again["number"] = json!(piece);
        again["url"] = json!(format!("https://github.test/o/r/issues/{piece}"));
        let again = Assignment::from_gathered(&again.to_string()).unwrap();
        let mut split = three_pieces_the_last_with_a_question();
        split["issue"]["number"] = json!(piece);
        let before = labels_of_each(&fake).len();
        check_against(split, &again)
            .unwrap()
            .file(&fake.gh(), fake.root(), fake.root(), UNIT)
            .unwrap();
        let may_start = if approved { vec![READY] } else { vec![] };
        assert_eq!(
            labels_of_each(&fake).split_off(before),
            [may_start.clone(), may_start, vec![]],
            "the pieces of #{piece}"
        );
    }
}

#[test]
fn after_a_failure_at_the_blocker_link_a_second_run_adds_that_link_and_then_the_approval() {
    let fake = Fake::new();
    fake.holds("fault", &json!({"write": 5, "lands": false}));
    let why = fake.files(two_pieces(), UNIT).unwrap_err();
    assert!(why.contains("HTTP 422"), "{why}");
    assert_eq!(approvals(&fake), Vec::<String>::new());
    let before = fake.writes().len();

    assert_eq!(fake.files(two_pieces(), UnitId(8)).unwrap(), FILED);
    let again = fake.writes().split_off(before);
    let approval = format!("labels[]={READY}");
    let post = ["api", "--silent", "-X", "POST"];
    assert_eq!(
        again,
        [
            [&post[..], &[BLOCKERS_OF_SOONER, "-F", "issue_id=9100"]].concat(),
            [&post[..], &["repos/o/r/issues/100/labels", "-f", &approval]].concat(),
        ]
    );
}

#[test]
fn a_run_stopped_at_any_write_is_finished_by_the_next_with_nothing_filed_linked_or_approved_twice()
{
    let split = three_pieces_the_last_with_a_question;
    let whole = Fake::new();
    let filed = whole.files(split(), UNIT).unwrap();
    assert_eq!(approvals(&whole).len(), 2);
    let writes = whole.writes().len();
    let stopped_at = &|write: usize, lands: bool| {
        let fake = Fake::new();
        fake.holds("fault", &json!({"write": write, "lands": lands}));
        fake.files(split(), UNIT).unwrap_err();
        assert_eq!(fake.files(split(), UNIT).unwrap(), filed);
        for name in ["issues", "links", "events"] {
            assert_eq!(
                fake.held(name),
                whole.held(name),
                "write {write}, lands: {lands}"
            );
        }
        let done = fake.writes().len();
        fake.files(split(), UNIT).unwrap();
        assert_eq!(fake.writes().len(), done, "a finished split writes nothing");
    };
    std::thread::scope(|cases| {
        for write in 1..=writes {
            cases.spawn(move || {
                stopped_at(write, false);
                stopped_at(write, true);
            });
        }
    });
}

#[test]
fn a_piece_the_owner_renamed_and_closed_is_reused_under_its_new_title() {
    let fake = Fake::new();
    fake.files(two_pieces(), UNIT).unwrap();
    let mut issues = fake.held("issues");
    issues[0]["title"] = json!("Load the greeting");
    issues[0]["state"] = json!("closed");
    issues[0]["body"] = json!(issues[0]["body"].as_str().unwrap().replace('\n', "\r\n"));
    fake.holds("issues", &issues);
    let before = fake.writes().len();
    assert_eq!(
        fake.files(two_pieces(), UNIT).unwrap(),
        ["Load the greeting (#100)", FILED[1]]
    );
    assert_eq!(fake.writes().len(), before);
}

#[test]
fn a_need_named_twice_is_linked_once() {
    let fake = Fake::new();
    let mut split = two_pieces();
    split["pieces"][1]["needs"] = json!(["file", "file"]);
    fake.files(split, UNIT).unwrap();
    assert_eq!(fake.links_written().len(), 3);
}

#[test]
fn only_an_issue_the_factory_filed_for_this_split_is_taken_for_a_piece() {
    let piece_mark = |piece: &str| marked_as("Text.", UNIT, Named::Piece(piece));
    let mut pull_request = someones_issue(4, "keeper", &piece_mark("file of #42"));
    pull_request["pull_request"] = json!({"url": "https://github.test/o/r/pull/4"});
    let mut unwritten = someones_issue(5, "keeper", "");
    unwritten["body"] = json!(null);
    let others = [
        someones_issue(1, "stranger", &piece_mark("file of #42")),
        someones_issue(2, "keeper", &piece_mark("file of #142")),
        someones_issue(3, "keeper", &marked("piece file of #42", UNIT)),
        pull_request,
        unwritten,
    ];
    let fake = Fake::new();
    fake.holds("issues", &json!(others));
    assert_eq!(
        fake.files(two_pieces(), UNIT).unwrap(),
        [
            "Read the greeting from a file (#105)",
            "Greet before the page loads (#106)"
        ]
    );
}

#[test]
fn a_reader_keeps_the_whole_split_without_creating_linking_or_approving_any_piece() {
    let fake = Fake::new();
    fake.holds("permission", &json!("READ"));
    let why = fake.files(two_pieces(), UNIT).unwrap_err();
    let path = why.split_once("Draft kept at ").unwrap().1;
    let kept: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(kept["pieces"].as_array().unwrap().len(), 2);
    assert_eq!(
        kept["pieces"][1]["needs"],
        two_pieces()["pieces"][1]["needs"]
    );
    assert!(fake.writes().is_empty());
}
