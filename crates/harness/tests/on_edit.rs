#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};

use support::{hooked, logged, session_began};
use wf::{NewUnit, Value, json};

const ON_EDIT: &str = "current+edit-machine-first";
const UP_FRONT: &str = "current+up-front-machine-first";
const MACHINE: &str = "crates/machines/src/x.rs";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

struct Worked {
    state: tempfile::TempDir,
    unit: i64,
}

impl Worked {
    fn under(arm: Option<&str>) -> Worked {
        let state = tempfile::tempdir().unwrap();
        let payload = json!({"repo": "o/r", "number": 42, "arm": arm});
        let unit = wf::ensure_unit(
            state.path(),
            "github:o/r#42",
            &NewUnit {
                title: "Greet the reader",
                body: "",
                kind: "issue",
                needs: &[],
                starts_from: None,
                payload: Some(&payload),
                labels: &[],
                priority: 0,
            },
        )
        .unwrap()
        .id()
        .0;
        let worked = Worked { state, unit };
        worked.session_begins(7);
        worked
    }

    fn picked_for(arm: &str) -> Worked {
        let worked = Worked::under(None);
        let picked = json!({"arm": arm, "second": arm, "share_set": 50, "share": 50});
        let journal =
            rusqlite::Connection::open(worked.state.path().join(wf::DATABASE_FILE)).unwrap();
        journal
            .execute(
                "INSERT INTO effect (unit, attempt, seq, kind, input, started_at)
                 VALUES (?1, 1, 0, 'observe', ?2, 0)",
                rusqlite::params![worked.unit, json!({"name": "picked_arm"}).to_string()],
            )
            .unwrap();
        journal
            .execute(
                "UPDATE effect SET result = ?1, ended_at = 0 WHERE id = last_insert_rowid()",
                [json!({"observed": "value", "value": picked}).to_string()],
            )
            .unwrap();
        worked
    }

    fn session_begins(&self, effect: i64) {
        let ask = json!({"prompt": "Fix it.", "may_run": [], "may_start": []});
        session_began(self.state.path(), effect, self.unit, &ask);
    }

    fn finishes(&self, effect: &str, conversation: &str, tool: &str, path: &Path) -> String {
        let unit = self.unit.to_string();
        self.hears(Some([&unit, "2", effect]), conversation, tool, path)
    }

    fn hears(
        &self,
        step: Option<[&str; 3]>,
        conversation: &str,
        tool: &str,
        path: &Path,
    ) -> String {
        let output = hooked(
            &root(),
            self.state.path(),
            step,
            &json!({
                "cwd": root(),
                "hook_event_name": "PostToolUse",
                "session_id": conversation,
                "tool_name": tool,
                "tool_input": {"file_path": path},
                "tool_response": {"filePath": path},
            }),
        );
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn edits(&self, effect: &str, conversation: &str, path: &str) -> String {
        self.finishes(effect, conversation, "Edit", &root().join(path))
    }

    fn deliveries(&self) -> Vec<Value> {
        logged(self.state.path(), "guide.delivered")
    }
}

fn context(printed: &str) -> String {
    let answer: Value = serde_json::from_str(printed).unwrap_or_else(|_| panic!("{printed:?}"));
    let output = &answer["hookSpecificOutput"];
    assert_eq!(output["hookEventName"], "PostToolUse");
    output["additionalContext"].as_str().unwrap().to_owned()
}

#[test]
fn the_first_edit_under_a_guides_paths_prints_its_body_and_the_next_prints_nothing() {
    for tool in ["Edit", "Write"] {
        let worked = Worked::under(Some(ON_EDIT));
        let first = worked.finishes("7", "one", tool, &root().join(MACHINE));
        assert!(context(&first).contains("cargo xtask machines"), "{first}");
        for path in [MACHINE, "machines/x.mmd"] {
            assert_eq!(worked.edits("7", "one", path), "", "{path}");
        }
        assert_eq!(
            worked.deliveries(),
            [json!({
                "unit": worked.unit,
                "attempt": 2,
                "effect": 7,
                "session": "one",
                "guide": "machine-first",
                "path": MACHINE,
            })]
        );
    }
}

#[test]
fn an_edit_in_a_unit_whose_arm_was_picked_by_the_share_prints_the_guide_that_arm_places() {
    let worked = Worked::picked_for(ON_EDIT);
    let printed = worked.edits("7", "one", MACHINE);
    assert!(
        context(&printed).contains("cargo xtask machines"),
        "{printed}"
    );
}

#[test]
fn another_session_of_the_unit_gets_the_body_again_and_a_continued_one_does_not() {
    let worked = Worked::under(Some(ON_EDIT));
    let first = worked.edits("7", "one", MACHINE);
    worked.session_begins(8);
    assert_eq!(
        worked.edits("8", "one", MACHINE),
        "",
        "Remember by conversation: one continued as a new step still holds the guide"
    );
    worked.session_begins(9);
    let again = worked.edits("9", "two", MACHINE);
    assert_eq!(context(&again), context(&first));
    let effects: Vec<Value> = worked
        .deliveries()
        .iter()
        .map(|delivered| delivered["effect"].clone())
        .collect();
    assert_eq!(effects, [7, 9]);
}

#[test]
fn an_edit_elsewhere_and_an_arm_that_places_no_guide_on_edit_print_and_log_nothing() {
    let on_edit = Worked::under(Some(ON_EDIT));
    for path in [
        "crates/harness/src/x.rs",
        "crates/machines-more/x.rs",
        "docs/crates/machines/x.md",
        "/elsewhere/crates/machines/src/x.rs",
    ] {
        assert_eq!(on_edit.edits("7", "one", path), "", "{path}");
    }
    let machine = root().join(MACHINE);
    assert_eq!(on_edit.finishes("7", "one", "Read", &machine), "");
    assert_eq!(on_edit.finishes("8", "one", "Edit", &machine), "");
    assert_eq!(on_edit.deliveries(), Vec::<Value>::new());
    for arm in [None, Some("current"), Some(UP_FRONT)] {
        let worked = Worked::under(arm);
        assert_eq!(worked.edits("7", "one", MACHINE), "", "{arm:?}");
        assert_eq!(worked.deliveries(), Vec::<Value>::new(), "{arm:?}");
    }
}

#[test]
fn a_session_with_no_unit_gets_the_text_a_lanes_session_gets_and_once() {
    let worked = Worked::under(Some(ON_EDIT));
    let in_a_lane = worked.edits("7", "one", MACHINE);
    let edited = root().join(MACHINE);
    let opened = worked.hears(None, "opened", "Edit", &edited);
    assert_eq!(context(&opened), context(&in_a_lane));
    assert_eq!(worked.hears(None, "opened", "Edit", &edited), "");
    assert_eq!(
        worked.deliveries()[1],
        json!({"session": "opened", "guide": "machine-first", "path": MACHINE})
    );
}
