use test_services::{Call, Scripted};
use tracker::Runs;

use super::Factory;
use super::up::tests::{asks_no_worker, open_run, up_of};
use crate::commands::{DATABASE_FILE, open_store};

const MODEL: &str = "TOY_MODEL";
const PLACE: &str = "TOY_PLACE";
const TOKEN: &str = "TOY_API_TOKEN";
const SECRET: &str = "synthetic-secret-value";

fn two_kinds() -> Factory {
    let nothing = |_: &mut lane::Take<'_>| Ok(lane::Took::Nothing(tracker::Wait::Empty));
    asks_no_worker()
        .lane("issues", nothing)
        .lane("docs", nothing)
}

fn with(factory: Factory, variables: &[(&str, &str)]) -> Factory {
    variables
        .iter()
        .fold(factory, |factory, (name, value)| factory.env(name, value))
}

struct World {
    dir: tempfile::TempDir,
    os: Scripted,
}

impl World {
    fn new() -> World {
        World {
            dir: tempfile::tempdir().unwrap(),
            os: Scripted::new(),
        }
    }

    fn up(&self, factory: &Factory, words: &[&str]) -> Result<String, String> {
        up_of(factory, &self.os, self.dir.path(), words)
    }

    fn ends_the_run(&self) {
        let now = jiff::Timestamp::UNIX_EPOCH;
        let mut store = open_store(&self.dir.path().join("state"), now).unwrap();
        let mut runs = Runs::new(&mut store);
        let run = runs.open_run().unwrap().unwrap();
        assert!(runs.close(&run, || now).unwrap());
    }

    fn store_holds(&self, text: &str) -> bool {
        let entries = std::fs::read_dir(self.dir.path().join("state")).unwrap();
        entries.map(|entry| entry.unwrap()).any(|entry| {
            let is_of_the_store = entry
                .file_name()
                .to_string_lossy()
                .starts_with(DATABASE_FILE);
            is_of_the_store
                && std::fs::read(entry.path())
                    .unwrap()
                    .windows(text.len())
                    .any(|window| window == text.as_bytes())
        })
    }
}

fn says(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "{part:?} in {text}");
    }
}

#[test]
fn a_preview_says_what_is_taken_over_and_an_option_beside_it_takes_only_its_own_part_out() {
    let world = World::new();
    let factory = with(two_kinds(), &[(MODEL, "one"), (PLACE, "here")]);
    let first = [
        "--kind", "issues=1", "--kind", "docs=1", "--only", "night", "--until", "2h",
    ];
    world.up(&factory, &first).unwrap();
    world.ends_the_run();
    let whole = world.up(&factory, &["--like-last", "--dry-run"]).unwrap();
    let kinds = "\n  kinds: issues, docs";
    let labels = "\n  only labels: night";
    let variables = ["\n  TOY_MODEL: \"one\"", "\n  TOY_PLACE: \"here\""];
    says(
        &whole,
        &["taken over from run 1", "\n  lanes: 2", kinds, labels],
    );
    says(&whole, &variables);
    says(
        &whole,
        &["not taken over:\n  its stop time: this run has none"],
    );
    assert_eq!(open_run(world.dir.path()), None);

    let beside = [
        "--like-last",
        "--only",
        "docs",
        "--until",
        "3h",
        "--dry-run",
    ];
    let part = world.up(&factory, &beside).unwrap();
    says(&part, &["\n  lanes: 2", kinds]);
    says(&part, &variables);
    assert!(
        !part.contains(labels) && !part.contains("stop time"),
        "{part}"
    );

    world.up(&factory, &["--like-last"]).unwrap();
    let run = open_run(world.dir.path()).unwrap();
    assert_eq!((run.lanes, run.until), (2, None));
    assert_eq!(run.kinds, ["issues", "docs"]);
    assert_eq!(run.only, ["night"]);
}

#[test]
fn path_and_home_come_from_this_shell_and_the_preview_says_so() {
    let world = World::new();
    let run = |path: &str| Factory::new("f").env("PATH", path).env(MODEL, "one");
    world.up(&run("/tools"), &["--lanes", "1"]).unwrap();
    world.ends_the_run();
    let bare = run("/bare");
    let said = "its PATH and HOME: this run passes on those of this shell";
    let shown = world.up(&bare, &["--like-last", "--dry-run"]).unwrap();
    says(&shown, &["not taken over:", said]);
    world.up(&bare, &["--like-last"]).unwrap();
    let passed: Vec<_> = world
        .os
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            Call::InstallService(service) => service.env.get("PATH").cloned(),
            _ => None,
        })
        .collect();
    assert_eq!(passed, ["/tools", "/bare"]);
}

#[test]
fn a_secret_of_the_last_run_is_named_never_stored_and_asked_for_until_given_or_left_out() {
    let world = World::new();
    let hidden_in_a_url = "https://someone:synthetic-password@example.com/r";
    let factory = with(
        asks_no_worker(),
        &[(MODEL, "one"), (TOKEN, SECRET), (PLACE, hidden_in_a_url)],
    );
    world.up(&factory, &["--lanes", "1"]).unwrap();
    world.ends_the_run();
    assert!(world.store_holds(TOKEN) && world.store_holds(PLACE));
    assert!(!world.store_holds(SECRET) && !world.store_holds("synthetic-password"));

    let without = with(asks_no_worker(), &[(MODEL, "one")]);
    let refused = world.up(&without, &["--like-last"]).unwrap_err();
    says(
        &refused,
        &[
            "does not pass them",
            "TOY_API_TOKEN, TOY_PLACE",
            "--change-setting TOY_API_TOKEN --change-setting TOY_PLACE",
        ],
    );
    assert_eq!(open_run(world.dir.path()), None);
    let given = world.up(&factory, &["--like-last", "--dry-run"]).unwrap();
    says(
        &given,
        &["TOY_API_TOKEN, TOY_PLACE", "this shell gives them"],
    );
    assert!(!given.contains(SECRET), "{given}");
    let left_out = [
        "--like-last",
        "--change-setting",
        TOKEN,
        "--change-setting",
        PLACE,
    ];
    world.up(&without, &left_out).unwrap();
}

#[test]
fn a_variable_the_code_sets_otherwise_is_refused_until_named() {
    let world = World::new();
    let one = with(asks_no_worker(), &[(MODEL, "one")]);
    let two = with(asks_no_worker(), &[(MODEL, "two")]);
    world.up(&one, &["--lanes", "1"]).unwrap();
    world.ends_the_run();
    let refused = world.up(&two, &["--like-last"]).unwrap_err();
    says(
        &refused,
        &[
            "TOY_MODEL: \"one\" in the run, \"two\" with this up",
            "--change-setting TOY_MODEL",
        ],
    );
    let named = ["--like-last", "--change-setting", MODEL];
    world.up(&two, &named).unwrap();
    world.ends_the_run();
    world.up(&two, &["--like-last"]).unwrap();
}

#[test]
fn like_last_is_refused_beside_an_open_run_and_where_none_has_ended() {
    let world = World::new();
    let factory = asks_no_worker();
    let refused = world.up(&factory, &["--like-last"]).unwrap_err();
    says(&refused, &["no run has ended here yet", "up --lanes N"]);
    world.up(&factory, &["--lanes", "1"]).unwrap();
    for words in [&["--like-last"][..], &["--like-last", "--dry-run"]] {
        let refused = world.up(&factory, words).unwrap_err();
        says(&refused, &["run 1 is open"]);
    }
}

#[test]
fn a_kind_or_a_stack_lander_the_factory_no_longer_has_is_refused_with_the_option_that_settles_it() {
    let world = World::new();
    let check = lane::RunCheck {
        name: String::from("gate"),
        command: vec![String::from("true")],
        time_limit: jiff::SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: lane::MustRunTests::OnATarget,
    };
    let lands_stacks = two_kinds().stack_lander(check, "gate");
    let first = ["--kind", "docs=1", "--stack-lander"];
    world.up(&lands_stacks, &first).unwrap();
    world.ends_the_run();
    let refused = world.up(&two_kinds(), &["--like-last"]).unwrap_err();
    says(&refused, &["--stack-lander=false"]);
    let one_kind =
        asks_no_worker().lane("issues", |_| Ok(lane::Took::Nothing(tracker::Wait::Empty)));
    let words = ["--like-last", "--stack-lander=false"];
    let refused = world.up(&one_kind, &words).unwrap_err();
    says(&refused, &["a lane of kind docs", "--kind"]);
    assert_eq!(open_run(world.dir.path()), None);
    world.up(&lands_stacks, &["--like-last"]).unwrap();
    assert!(open_run(world.dir.path()).unwrap().stack_lander);
}
