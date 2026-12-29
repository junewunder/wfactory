use std::sync::{Arc, Mutex};

use wf::{Outcome, Value, json};

use super::arms::given_while;
use super::{ARM, FAILED, Factory, GATE, passes, raw_answer, stops, support, wrote};
use crate::arm::{self, Arm};
use crate::guide::{self, Guides, Moment};
use support::exited;

const NAME: &str = "machine-first";
const FILE: &str = ".wf-gathered/machine-first.md";
const CALLS: &str = "Greet the reader from a State Machine.";
const CALLS_FOR_NOTHING: &str = "Greet the reader from this machine, in every state.";

struct Worked {
    asks: Vec<Value>,
    given: Vec<Value>,
    steps: Vec<(String, Option<String>)>,
    files: Vec<Option<String>>,
}

impl Worked {
    fn prompts(&self) -> Vec<&str> {
        self.asks
            .iter()
            .map(|ask| ask["prompt"].as_str().unwrap())
            .collect()
    }

    fn step_named(&self, kind: &str, name: &str) -> usize {
        self.steps
            .iter()
            .filter(|(of, named)| of == kind && named.as_deref() == Some(name))
            .count()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Until {
    TheFix,
    TheFirstSession,
}

fn offering(moment: Moment) -> Arm {
    Arm {
        guides: Guides::all_at(moment),
        ..arm::named(None).unwrap()
    }
}

fn worked(body: &str, moment: Moment, until: Until) -> Worked {
    worked_in_a_checkout_with(&[], body, offering(moment), until)
}

fn worked_in_a_checkout_with(files: &[(&str, &str)], body: &str, arm: Arm, until: Until) -> Worked {
    ARM.set(Some(arm));
    let factory = Factory::new(&[], None);
    for (file, text) in files {
        support::push_elsewhere(&factory.harness.origin, file, text);
    }
    let mut issue = raw_answer(&[]);
    issue["body"] = json!(body);
    std::fs::write(
        factory.harness.dir.path().join("issue.json"),
        issue.to_string(),
    )
    .unwrap();
    std::fs::write(factory.gh_state.join("checks"), FAILED).unwrap();
    let files = Arc::new(Mutex::new(Vec::new()));
    let seen = files.clone();
    factory.harness.check_does(GATE, move |spec| {
        let file = std::fs::read_to_string(spec.dir.join(FILE)).ok();
        seen.lock().unwrap().push(file);
        vec![exited(0)]
    });
    if until != Until::TheFirstSession {
        factory.session(wrote()).session(passes());
    }
    factory.session(stops());
    let given = given_while(|| {
        let settled = factory.work();
        assert!(
            matches!(settled.last().unwrap().ended, Ok(Outcome::Cant { .. })),
            "{settled:?}"
        );
    });
    ARM.set(None);
    let sql = factory.harness.sql();
    let asks = sql
        .prepare("SELECT input FROM effect WHERE kind = 'session' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|input| serde_json::from_str(&input.unwrap()).unwrap())
        .collect();
    let steps = sql
        .prepare("SELECT kind, json_extract(input, '$.name') FROM effect ORDER BY id")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let files = files.lock().unwrap().clone();
    Worked {
        asks,
        given,
        steps,
        files,
    }
}

#[test]
fn an_assignment_with_a_guides_word_gets_its_cue_and_its_file_outside_the_first_inputs() {
    let never = worked(CALLS, Moment::Never, Until::TheFix);
    assert!(never.given.iter().all(|given| given["guides"] == ""));
    assert_eq!(never.step_named("observe", guide::OBSERVED), 0);
    assert_eq!(never.step_named("gather", "machine-first.md"), 0);

    let cued = worked(CALLS, Moment::Cue, Until::TheFix);
    let cue = format!(
        "\n\nThis assignment may add or change a component with states. If so, read `{FILE}` first."
    );
    assert_eq!(
        [cued.asks.len(), never.asks.len()],
        [2, 2],
        "one session works and one fixes"
    );
    for (ask, without) in cued.asks.iter().zip(&never.asks) {
        let prompt = ask["prompt"].as_str().unwrap();
        assert_eq!(prompt.matches(&cue).count(), 1, "{prompt}");
        assert_eq!(prompt.replace(&cue, ""), without["prompt"]);
        assert_eq!(
            ask["read_first"], without["read_first"],
            "read_inputs returns read_first, so a guide there is read by a session that never chose to"
        );
        let first = ask["read_first"].as_array().unwrap();
        assert_eq!(first.len(), 1, "{first:?}");
        assert_eq!(first[0]["name"], crate::ASSIGNMENT);
    }
    assert!(!cued.given.is_empty());
    assert!(cued.given.iter().all(|given| given["guides"] == NAME));
    assert!(!cued.files.is_empty());
    for file in &cued.files {
        let body = file.as_deref().unwrap();
        assert!(body.contains("cargo xtask machines"), "{body}");
        assert!(!cued.prompts().iter().any(|prompt| prompt.contains(body)));
    }
    assert_eq!(cued.step_named("observe", guide::OBSERVED), 1);
    assert_eq!(cued.step_named("gather", "machine-first.md"), 1);
}

#[test]
fn without_a_guides_words_only_a_guide_up_front_is_given_and_it_takes_no_step() {
    let cued = worked(CALLS_FOR_NOTHING, Moment::Cue, Until::TheFirstSession);
    let never = worked(CALLS_FOR_NOTHING, Moment::Never, Until::TheFirstSession);
    assert_eq!(cued.asks.len(), 1);
    assert_eq!(cued.asks, never.asks);
    assert!(cued.given.iter().all(|given| given["guides"] == ""));
    assert_eq!(cued.step_named("observe", guide::OBSERVED), 1);
    assert_eq!(cued.step_named("gather", "machine-first.md"), 0);

    let up_front = worked(CALLS_FOR_NOTHING, Moment::UpFront, Until::TheFirstSession);
    for prompt in up_front.prompts() {
        assert!(
            prompt.contains("cargo xtask machines`. It writes"),
            "{prompt}"
        );
        assert!(!prompt.contains(FILE), "{prompt}");
    }
    let every = guide::tests::names().collect::<Vec<_>>().join(",");
    assert!(up_front.given.iter().all(|given| given["guides"] == every));
    assert_eq!(
        up_front.steps, never.steps,
        "a guide up front takes no step"
    );
}

const WAVE: (&str, &str) = (
    "guides/wave.md",
    "+++\ncue = \"This may wave.\"\nwords = [\"greet the reader\"]\n+++\nWave with one hand.",
);
const BOW: (&str, &str) = (
    "apps/a/guides/bow.md",
    "+++\ncue = \"This may bow.\"\nwords = [\"state machine\"]\n+++\nBow once.",
);
const MACHINE_FIRST: (&str, &str) = (
    "guides/machine-first.md",
    include_str!("../../../../../guides/machine-first.md"),
);

#[test]
fn the_current_arm_points_to_each_guide_of_the_checkout_whose_words_are_said() {
    let under = |arm: &str, body: &str| {
        let arm = arm::named(Some(arm.to_owned())).unwrap();
        worked_in_a_checkout_with(
            &[MACHINE_FIRST, WAVE, BOW],
            body,
            arm,
            Until::TheFirstSession,
        )
    };
    for (body, given) in [
        (CALLS, "bow,machine-first,wave"),
        (CALLS_FOR_NOTHING, "wave"),
        ("Say hello.", ""),
    ] {
        let worked = under(arm::CURRENT, body);
        assert!(!worked.given.is_empty());
        assert!(
            worked.given.iter().all(|it| it["guides"] == given),
            "{given:?}: {:?}",
            worked.given
        );
        for (name, cue) in [
            ("wave", "This may wave."),
            ("bow", "This may bow."),
            (
                NAME,
                "This assignment may add or change a component with states.",
            ),
        ] {
            let line = format!("{cue} If so, read `.wf-gathered/{name}.md` first.");
            let is_given = given.split(',').any(|it| it == name);
            for prompt in worked.prompts() {
                assert_eq!(prompt.contains(&line), is_given, "{prompt}");
            }
            let gathered = worked.step_named("gather", &format!("{name}.md"));
            assert_eq!(gathered, usize::from(is_given), "{name}");
        }
    }
    let minimal = under(arm::MINIMAL, CALLS);
    assert!(minimal.given.iter().all(|it| it["guides"] == ""));
    assert_eq!(minimal.step_named("observe", guide::OBSERVED), 0);
    let placed = under("current+cue-machine-first", CALLS);
    assert!(
        placed
            .given
            .iter()
            .all(|it| it["guides"] == "machine-first,bow,wave"),
        "{:?}",
        placed.given
    );
}
