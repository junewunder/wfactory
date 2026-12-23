#![allow(clippy::unwrap_used, clippy::panic)]

use wf::{Answer, QuestionId, Reply, Submitter, Tracker, Unit, UnitId};

use super::*;
use crate::intake::tests::{from_raw, raw_answer};

const RESERVATION: &str = "## The owner's call\n\n- Hello.\n- Hi.";
const KEY: &str = "body/the-owners-call";

type Edit = fn(&Attempt);

struct Attempt {
    tree: tempfile::TempDir,
    unit: Unit,
    start: String,
}

impl Attempt {
    fn begins(body: &str) -> Attempt {
        let tree = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let mut attempt = Attempt {
            tree,
            unit: unit(state.path()),
            start: String::new(),
        };
        attempt.git(&["init", "-q"]);
        attempt.writes("kept.txt", "kept");
        attempt.commits();
        attempt.start = attempt.git(&["rev-parse", "HEAD"]);
        let mut issue = from_raw(&raw_answer(&[])).unwrap();
        issue.body = body.to_owned();
        issue.comments.clear();
        std::fs::create_dir(attempt.tree.path().join(lane::GATHERED_DIR)).unwrap();
        for (name, content) in [
            (".gitignore", "*\n".to_owned()),
            (BEGAN_AT, attempt.start.clone()),
            (ISSUE, issue.to_json().unwrap()),
        ] {
            std::fs::write(gathered(attempt.tree.path(), name), content).unwrap();
        }
        attempt
    }

    fn git(&self, args: &[&str]) -> String {
        let ran = Command::new("git")
            .current_dir(self.tree.path())
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(ran.status.success(), "git {args:?}: {ran:?}");
        String::from_utf8(ran.stdout).unwrap().trim().to_owned()
    }

    fn writes(&self, name: &str, content: &str) {
        std::fs::write(self.tree.path().join(name), content).unwrap();
    }

    fn commits(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "work"]);
    }

    fn hands_in(&self, plan: &Value, answers: &[Answer]) -> Result<String, String> {
        let ToolFn::OnUnit(call) = PlanFirst::offered().tool().call else {
            panic!("{TOOL} must be given its unit");
        };
        call(
            &ToolScope {
                unit: &self.unit,
                attempt: 1,
                submitter: Submitter::Session,
                session: "a session",
                workspace: self.tree.path(),
                answers,
            },
            plan,
        )
    }

    fn accepted(&self) -> Option<Plan> {
        accepted(self.tree.path()).unwrap()
    }
}

fn unit(state: &Path) -> Unit {
    let id = wf::add_unit(state, "Say hello", "", "trial").unwrap();
    let database = state.join(wf::DATABASE_FILE);
    let mut store = store::Store::open(&database, uuid::Uuid::nil()).unwrap();
    Tracker::new(&mut store).show(UnitId(id)).unwrap().0
}

fn plan(choices: Value) -> Value {
    json!({"approach": "Greet in one line.", "choices": choices})
}

#[test]
fn no_plan_is_taken_once_the_tree_differs_from_where_the_attempt_began() {
    let edits: [(&str, Edit); 4] = [
        ("kept.txt", |attempt| attempt.writes("kept.txt", "edited")),
        ("new.txt", |attempt| attempt.writes("new.txt", "new")),
        ("new.txt", |attempt| {
            attempt.writes("new.txt", "new");
            attempt.commits();
        }),
        ("kept.txt", |attempt| {
            std::fs::remove_file(attempt.tree.path().join("kept.txt")).unwrap();
        }),
    ];
    for (changed, edit) in edits {
        let attempt = Attempt::begins("Greet the reader.");
        edit(&attempt);
        let why = attempt.hands_in(&plan(json!([])), &[]).unwrap_err();
        assert!(
            why.contains(changed) && why.contains(&attempt.start),
            "{why}"
        );
        assert_eq!(attempt.accepted(), None);
        attempt.git(&[
            "restore",
            &format!("--source={}", attempt.start),
            "--staged",
            "--worktree",
            ":/",
        ]);
        attempt.git(&["clean", "-fdq"]);
        attempt.hands_in(&plan(json!([])), &[]).unwrap();
        assert!(attempt.accepted().is_some());
    }
}

#[test]
fn an_accepted_plan_stands_when_a_later_one_is_refused() {
    let attempt = Attempt::begins("Greet the reader.");
    attempt.hands_in(&plan(json!([])), &[]).unwrap();
    let first = attempt.accepted();
    attempt.writes("kept.txt", "edited");
    let why = attempt.hands_in(&plan(json!([])), &[]).unwrap_err();
    assert!(why.contains("stands"), "{why}");
    assert_eq!(attempt.accepted(), first);
}

#[test]
fn a_reserved_pick_needs_one_of_the_units_answers() {
    let attempt = Attempt::begins(RESERVATION);
    let pick = plan(json!([{
        "what": "Greeting",
        "decision": {"pick": "Hello"},
        "reservation": {"key": KEY, "answeredBy": {"question": 7}}
    }]));
    let why = attempt.hands_in(&pick, &[]).unwrap_err();
    assert!(why.contains(KEY), "{why}");
    assert_eq!(attempt.accepted(), None);
    let answer = Answer {
        question: QuestionId(7),
        title: "Which greeting?".into(),
        reply: Reply::Withdrawn {
            note: "Either is fine.".into(),
        },
    };
    attempt.hands_in(&pick, &[answer]).unwrap();
    assert_eq!(serde_json::to_value(attempt.accepted()).unwrap(), pick);
}

#[test]
fn a_plan_that_is_not_one_is_refused_by_the_field_at_fault() {
    let attempt = Attempt::begins("Greet the reader.");
    for (wrong, field) in [
        (json!({"choices": []}), "approach"),
        (json!({"approach": " ", "choices": []}), "approach"),
        (
            plan(json!([{"what": "Greeting", "decision": "mine"}])),
            "decision",
        ),
    ] {
        let why = attempt.hands_in(&wrong, &[]).unwrap_err();
        assert!(why.contains(field), "{why}");
    }
    assert_eq!(attempt.accepted(), None);
}
