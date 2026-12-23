use std::sync::{Arc, Mutex};

use wf::{Outcome, Value, json};

use super::arms::given_while;
use super::{ARM, FAILED, Factory, GATE, PASSED, passes, raw_answer, support, wrote};
use crate::arm;
use crate::guide::{self, Guides, Moment};
use support::{SessionPlan, exited};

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

fn worked(body: &str, moment: Option<Moment>) -> Worked {
    ARM.set(moment.map(|moment| arm::Arm {
        guides: Guides::all_at(moment),
        ..arm::named(None).unwrap()
    }));
    let factory = Factory::new(&[], None);
    let mut issue = raw_answer(&[]);
    issue["body"] = json!(body);
    std::fs::write(
        factory.harness.dir.path().join("issue.json"),
        issue.to_string(),
    )
    .unwrap();
    let checks = factory.gh_state.join("checks");
    std::fs::write(&checks, FAILED).unwrap();
    let files = Arc::new(Mutex::new(Vec::new()));
    let seen = files.clone();
    factory.harness.check_does(GATE, move |spec| {
        let mut seen = seen.lock().unwrap();
        seen.push(std::fs::read_to_string(spec.dir.join(FILE)).ok());
        if seen.len() > 1 {
            std::fs::write(&checks, PASSED).unwrap();
        }
        vec![exited(0)]
    });
    factory
        .session(wrote())
        .session(passes())
        .session(SessionPlan::done("hello, world!"))
        .session(passes());
    let given = given_while(|| {
        let settled = factory.work();
        assert!(
            matches!(settled.last().unwrap().ended, Ok(Outcome::Landed(_))),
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
    let cued = worked(CALLS, Some(Moment::Cue));
    let never = worked(CALLS, Some(Moment::Never));
    let cue = format!(
        "\n\nThis assignment may add or change a component with states. If so, read `{FILE}` first."
    );
    assert_eq!(cued.asks.len(), 2, "one session works and one fixes");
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
fn an_assignment_without_a_guides_words_gets_the_prompt_of_an_arm_that_never_offers_it() {
    let cued = worked(CALLS_FOR_NOTHING, Some(Moment::Cue));
    let never = worked(CALLS_FOR_NOTHING, Some(Moment::Never));
    assert_eq!(cued.asks, never.asks);
    assert!(cued.given.iter().all(|given| given["guides"] == ""));
    assert!(cued.files.iter().all(Option::is_none));
    assert_eq!(cued.step_named("observe", guide::OBSERVED), 1);
    assert_eq!(cued.step_named("gather", "machine-first.md"), 0);
}

#[test]
fn a_guide_up_front_is_in_every_prompt_and_takes_no_step() {
    let up_front = worked(CALLS_FOR_NOTHING, Some(Moment::UpFront));
    let never = worked(CALLS_FOR_NOTHING, Some(Moment::Never));
    for prompt in up_front.prompts() {
        assert!(
            prompt.contains("cargo xtask machines`. It writes"),
            "{prompt}"
        );
        assert!(!prompt.contains(FILE), "{prompt}");
    }
    assert!(up_front.given.iter().all(|given| given["guides"] == NAME));
    assert_eq!(up_front.steps, never.steps);
}

#[test]
fn the_current_arm_offers_no_guide_even_to_an_assignment_that_calls_for_one() {
    let current = worked(CALLS, None);
    let never = worked(CALLS, Some(Moment::Never));
    assert_eq!(current.asks, never.asks);
    assert_eq!(current.steps, never.steps);
    assert!(current.given.iter().all(|given| given["guides"] == ""));
    assert_eq!(current.step_named("observe", guide::OBSERVED), 0);
    assert_eq!(current.step_named("gather", "machine-first.md"), 0);
}
