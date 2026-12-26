use std::sync::{Arc, Mutex};

use wf::{Outcome, Value, json};

use super::arms::given_while;
use super::{ARM, FAILED, Factory, GATE, PASSED, passes, raw_answer, stops, support, wrote};
use crate::arm::{self, Arm};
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

#[derive(Clone, Copy, PartialEq)]
enum Until {
    Landed,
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
    if until != Until::TheFirstSession {
        factory.session(wrote()).session(passes());
    }
    match until {
        Until::Landed => factory
            .session(SessionPlan::done("hello, world!"))
            .session(passes()),
        Until::TheFix | Until::TheFirstSession => factory.session(stops()),
    };
    let given = given_while(|| {
        let settled = factory.work();
        let ended = &settled.last().unwrap().ended;
        assert!(
            match until {
                Until::Landed => matches!(ended, Ok(Outcome::Landed(_))),
                Until::TheFix | Until::TheFirstSession => matches!(ended, Ok(Outcome::Cant { .. })),
            },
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

    let cued = worked(CALLS, Moment::Cue, Until::Landed);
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
fn an_assignment_without_a_guides_words_gets_the_prompt_of_an_arm_that_never_offers_it() {
    let cued = worked(CALLS_FOR_NOTHING, Moment::Cue, Until::TheFirstSession);
    let never = worked(CALLS_FOR_NOTHING, Moment::Never, Until::TheFirstSession);
    assert_eq!(cued.asks.len(), 1);
    assert_eq!(cued.asks, never.asks);
    assert!(cued.given.iter().all(|given| given["guides"] == ""));
    assert_eq!(cued.step_named("observe", guide::OBSERVED), 1);
    assert_eq!(cued.step_named("gather", "machine-first.md"), 0);
}

#[test]
fn a_guide_up_front_is_in_every_prompt_and_takes_no_step() {
    let never = worked(CALLS_FOR_NOTHING, Moment::Never, Until::TheFirstSession);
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
const HELD_OUT: (&str, &str) = (
    "guides/machine-first.md",
    include_str!("../../../../../guides/machine-first.md"),
);

#[test]
fn the_current_arm_points_to_each_guide_of_the_checkout_whose_words_are_said_but_the_one_held_out()
{
    let under = |arm: &str, files: &[(&str, &str)], body: &str| {
        let arm = arm::named(Some(arm.to_owned())).unwrap();
        worked_in_a_checkout_with(files, body, arm, Until::TheFirstSession)
    };
    let every = [HELD_OUT, WAVE, BOW];
    for (files, body, given) in [
        (&every[..1], CALLS, ""),
        (&every[..2], CALLS, "wave"),
        (&every, CALLS, "bow,wave"),
        (&every, CALLS_FOR_NOTHING, "wave"),
        (&every, "Say hello.", ""),
    ] {
        let worked = under(arm::CURRENT, files, body);
        assert!(!worked.given.is_empty());
        assert!(
            worked.given.iter().all(|it| it["guides"] == given),
            "{given:?}: {:?}",
            worked.given
        );
        for (name, cue) in [("wave", "This may wave."), ("bow", "This may bow.")] {
            let line = format!("{cue} If so, read `.wf-gathered/{name}.md` first.");
            let is_given = given.split(',').any(|it| it == name);
            for prompt in worked.prompts() {
                assert_eq!(prompt.contains(&line), is_given, "{prompt}");
            }
            let gathered = worked.step_named("gather", &format!("{name}.md"));
            assert_eq!(gathered, usize::from(is_given), "{name}");
        }
        assert_eq!(worked.step_named("gather", "machine-first.md"), 0);
    }
    let minimal = under(arm::MINIMAL, &every, CALLS);
    assert!(minimal.given.iter().all(|it| it["guides"] == ""));
    assert_eq!(minimal.step_named("observe", guide::OBSERVED), 0);
    let placed = under("current+cue-machine-first", &every, CALLS);
    assert!(
        placed
            .given
            .iter()
            .all(|it| it["guides"] == "machine-first,bow,wave"),
        "{:?}",
        placed.given
    );
}
