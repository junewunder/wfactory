#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::{Path, PathBuf};

use support::{git, hooked, logged, session_began};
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
    checkout: PathBuf,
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
        let worked = Worked {
            state,
            unit,
            checkout: root(),
        };
        worked.session_begins(7);
        worked
    }

    fn in_a_checkout(self, checkout: &Path) -> Worked {
        Worked {
            checkout: checkout.canonicalize().unwrap(),
            ..self
        }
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
            &self.checkout,
            self.state.path(),
            step,
            &json!({
                "cwd": self.checkout,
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
        self.finishes(effect, conversation, "Edit", &self.checkout.join(path))
    }

    fn deliveries(&self) -> Vec<Value> {
        logged(self.state.path(), "guide.delivered")
    }
}

fn words_of_machine_first() -> usize {
    let text = include_str!("../../../guides/machine-first.md");
    let (_, body) = text.rsplit_once("+++").unwrap();
    body.split_whitespace().count()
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
                "cue": "paths",
                "path": MACHINE,
                "body_words": words_of_machine_first(),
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
fn an_edit_elsewhere_and_an_arm_that_places_the_guide_up_front_print_and_log_nothing() {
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
    let up_front = Worked::under(Some(UP_FRONT));
    assert_eq!(up_front.edits("7", "one", MACHINE), "");
    assert_eq!(up_front.deliveries(), Vec::<Value>::new());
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
        json!({"session": "opened", "guide": "machine-first", "cue": "paths", "path": MACHINE, "body_words": words_of_machine_first()})
    );
}

fn guide(paths: &str, body: &str) -> String {
    format!("+++\ncue = \"When it applies.\"\npaths = [\"{paths}\"]\n+++\n{body}\n")
}

fn fixture() -> tempfile::TempDir {
    let checkout = tempfile::tempdir().unwrap();
    git(checkout.path(), &["init", "-q"]);
    for (file, text) in [
        (
            "crates/harness/hook.sh",
            include_str!("../hook.sh").to_owned(),
        ),
        (
            "guides/machine-first.md",
            include_str!("../../../guides/machine-first.md").to_owned(),
        ),
        ("guides/greet.md", guide("greetings/**", "Greet everyone.")),
    ] {
        put(checkout.path(), file, &text);
    }
    checkout
}

fn put(checkout: &Path, file: &str, text: &str) {
    let file = checkout.join(file);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

#[test]
fn a_lane_under_the_current_arm_gets_each_guide_of_its_checkout_once() {
    let checkout = fixture();
    let worked = Worked::under(None).in_a_checkout(checkout.path());
    assert_eq!(
        context(&worked.edits("7", "one", "greetings/a.txt")),
        "Greet everyone."
    );
    assert_eq!(worked.edits("7", "one", "greetings/b.txt"), "");
    let machine_first = context(&worked.edits("7", "one", MACHINE));
    assert!(
        machine_first.contains("cargo xtask machines"),
        "{machine_first}"
    );
    assert_eq!(worked.edits("7", "one", "machines/x.mmd"), "");
    assert_eq!(worked.edits("7", "one", "partings/a.txt"), "");

    put(
        checkout.path(),
        "guides/part.md",
        &guide("partings/**", "Part as friends."),
    );
    assert_eq!(
        context(&worked.edits("7", "one", "partings/a.txt")),
        "Part as friends."
    );
    let given = |guide: &str, path: &str, body_words: usize| {
        json!({
            "unit": worked.unit,
            "attempt": 2,
            "effect": 7,
            "session": "one",
            "guide": guide,
            "cue": "paths",
            "path": path,
            "body_words": body_words,
        })
    };
    assert_eq!(
        worked.deliveries(),
        [
            given("greet", "greetings/a.txt", 2),
            given("machine-first", MACHINE, words_of_machine_first()),
            given("part", "partings/a.txt", 3)
        ]
    );
}

#[test]
fn a_guide_reaches_an_edit_however_the_session_spells_its_path() {
    let checkout = fixture();
    let git_entry = checkout.path().join(".git");
    let store = tempfile::tempdir().unwrap();
    let moved = store.path().join("store");
    git(
        checkout.path(),
        &["init", "-q", "--separate-git-dir", moved.to_str().unwrap()],
    );
    let other_case = checkout.path().join(".GIT");
    if !other_case.exists() {
        std::fs::hard_link(git_entry, other_case).unwrap();
    }
    std::fs::create_dir(checkout.path().join("greetings")).unwrap();
    let worked = Worked::under(None).in_a_checkout(checkout.path());
    for (session, spelled) in [
        ("one", "Greetings/new.txt"),
        ("two", "gone/../greetings/new.txt"),
        ("three", "./GREETINGS/deeper/new.txt"),
    ] {
        let printed = worked.edits("7", session, spelled);
        assert_eq!(context(&printed), "Greet everyone.", "{spelled}");
    }
    let paths: Vec<Value> = worked
        .deliveries()
        .iter()
        .map(|delivered| delivered["path"].clone())
        .collect();
    assert_eq!(
        paths,
        [
            "greetings/new.txt",
            "greetings/new.txt",
            "greetings/deeper/new.txt"
        ]
    );
}

#[test]
fn an_arm_that_places_one_guide_on_edit_gives_the_others_too_and_minimal_gives_none() {
    let checkout = fixture();
    let on_edit = Worked::under(Some(ON_EDIT)).in_a_checkout(checkout.path());
    let printed = on_edit.edits("7", "one", MACHINE);
    assert!(
        context(&printed).contains("cargo xtask machines"),
        "{printed}"
    );
    assert_eq!(
        context(&on_edit.edits("7", "one", "greetings/a.txt")),
        "Greet everyone."
    );
    let minimal = Worked::under(Some("minimal")).in_a_checkout(checkout.path());
    for path in [MACHINE, "greetings/a.txt"] {
        assert_eq!(minimal.edits("7", "one", path), "", "{path}");
    }
    assert_eq!(minimal.deliveries(), Vec::<Value>::new());
}

struct About {
    guide: &'static str,
    given_for: &'static [&'static str],
    not_for: &'static [&'static str],
}

const EACH_GUIDE: &[About] = &[
    About {
        guide: "factory-in-a-test",
        given_for: &["crates/wf/tests/end_to_end.rs", "examples/toy/tests/up.rs"],
        not_for: &[
            "crates/harness/src/rules/tests.rs",
            "crates/test-services/src/lib.rs",
            "examples/toy/src/main.rs",
        ],
    },
    About {
        guide: "log-schema",
        given_for: &["crates/logdb/src/schema.rs"],
        not_for: &["crates/logdb/src/read.rs", "crates/store/src/schema.rs"],
    },
    About {
        guide: "machine-first",
        given_for: &["crates/machines/src/lib.rs"],
        not_for: &["crates/tracker/src/lib.rs"],
    },
    About {
        guide: "unit-program",
        given_for: &[
            "crates/harness/src/issue_work.rs",
            "crates/harness/src/issue_work/rounds.rs",
            "crates/lane/src/add_unit.rs",
            "crates/lane/src/missing_check_program.rs",
            "crates/lane/src/observe.rs",
        ],
        not_for: &["crates/harness/src/rules.rs", "crates/lane/src/clock.rs"],
    },
];

#[test]
fn each_guide_of_this_repo_is_given_for_a_path_it_is_about_and_none_for_a_neighbor() {
    let guides = guides::in_checkout(&root()).unwrap().guides;
    let there: Vec<&str> = guides.iter().map(|guide| guide.name.as_str()).collect();
    let tried: Vec<&str> = EACH_GUIDE.iter().map(|about| about.guide).collect();
    assert_eq!(
        there, tried,
        "Give each guide of the repo its place in EACH_GUIDE, by name: files it is about, and files beside them that it is not"
    );
    let worked = Worked::under(None);
    let edits = |session: &str, path: &str| {
        let file = root().join(path);
        assert!(file.is_file(), "{path} is gone: name a file that is there");
        worked.hears(None, session, "Edit", &file)
    };
    for (guide, about) in guides.iter().zip(EACH_GUIDE) {
        for path in about.given_for {
            assert_eq!(context(&edits(path, path)), guide.body, "{path}");
        }
        for path in about.not_for {
            assert_eq!(edits("beside", path), "", "{path}");
        }
    }
}
