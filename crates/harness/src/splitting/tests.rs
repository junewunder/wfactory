#![allow(clippy::unwrap_used)]

use wf::{Tracker, Unit, UnitId};

use super::*;
use crate::intake::split::tests::{assignment, two_pieces};

const SESSION: &str = "the session";

struct Tree {
    dir: tempfile::TempDir,
    unit: Unit,
}

impl Tree {
    fn new() -> Tree {
        let dir = tempfile::tempdir().unwrap();
        let gathered = lane::gathered_dir(dir.path());
        std::fs::create_dir_all(&gathered).unwrap();
        std::fs::write(gathered.join(ASSIGNMENT), assignment().to_json().unwrap()).unwrap();
        let state = dir.path().join("state");
        let unit = wf::add_unit(&state, "Greet sooner", "", crate::KIND).unwrap();
        let mut store =
            store::Store::open(&state.join(wf::DATABASE_FILE), uuid::Uuid::now_v7()).unwrap();
        let (unit, _) = Tracker::new(&mut store).show(UnitId(unit)).unwrap();
        Tree { dir, unit }
    }

    fn declares(&self, submitter: Submitter, split: &Value) -> Result<String, String> {
        let ToolFn::OnUnit(call) = tool().call else {
            return Err(format!("{TOOL} must be given its unit"));
        };
        call(
            &ToolScope {
                unit: &self.unit,
                attempt: 1,
                submitter,
                session: SESSION,
                workspace: self.dir.path(),
                answers: &[],
            },
            split,
        )
    }

    fn declared(&self) -> Option<CheckedSplit> {
        self.declared_when_finished_by(SESSION)
    }

    fn declared_when_finished_by(&self, session: &str) -> Option<CheckedSplit> {
        declared(self.dir.path(), session, &assignment()).unwrap()
    }
}

fn one_piece() -> Value {
    let mut split = two_pieces();
    split["pieces"].as_array_mut().unwrap().pop();
    split
}

#[test]
fn splitting_is_off_until_the_owner_decides() {
    assert_eq!(
        SPLITTING,
        Splitting { on: false },
        "Leave SPLITTING off: whether a session may split an approved issue is the owner's decision (#636)"
    );
}

#[test]
fn the_last_call_counts_and_a_refused_one_leaves_no_split() {
    let tree = Tree::new();
    assert_eq!(tree.declared(), None);
    tree.declares(Submitter::Session, &two_pieces()).unwrap();
    let accepted = tree.declared().unwrap();
    let titles: Vec<String> = accepted.render().into_iter().map(|it| it.title).collect();
    assert_eq!(
        titles,
        [
            "Read the greeting from a file",
            "Greet before the page loads"
        ]
    );

    let refused = tree.declares(Submitter::Session, &one_piece()).unwrap_err();
    assert!(refused.contains("`file` is the only piece"), "{refused}");
    assert_eq!(tree.declared(), None);

    let mut untyped = two_pieces();
    untyped["pieces"][1]["doneWhen"] = json!("soon");
    let refused = tree.declares(Submitter::Session, &untyped).unwrap_err();
    assert!(refused.contains("pieces[1].doneWhen"), "{refused}");
    assert_eq!(tree.declared(), None);
}

#[test]
fn a_reviewer_cannot_split_the_issue_nor_undo_a_split() {
    let tree = Tree::new();
    tree.declares(Submitter::Review, &two_pieces()).unwrap_err();
    assert_eq!(tree.declared(), None);
    tree.declares(Submitter::Session, &two_pieces()).unwrap();
    tree.declares(Submitter::Review, &one_piece()).unwrap_err();
    assert!(tree.declared().is_some());
}

#[test]
fn a_split_counts_only_for_the_session_that_declared_it() {
    let tree = Tree::new();
    tree.declares(Submitter::Session, &two_pieces()).unwrap();
    assert_eq!(tree.declared_when_finished_by("a later session"), None);
    assert!(tree.declared().is_some());
}

#[test]
fn a_record_the_validator_never_accepted_is_not_filed() {
    let tree = Tree::new();
    let kept = json!({"session": SESSION, "split": one_piece()});
    std::fs::write(declared_at(tree.dir.path()), kept.to_string()).unwrap();
    let refused = declared(tree.dir.path(), SESSION, &assignment()).unwrap_err();
    assert!(refused.contains("only piece"), "{refused}");
}
