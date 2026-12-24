#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Once};

use experiments::{
    Closing, Design, EarlierClosing, Event, Matched, New, Outcome, Parent, Record, Records,
    Relation, State, Targeted,
};
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

const PARENT: &str = r##"id = "E-002"
name = "Made-up sign"
status = "open"
goal = "made/up#12"
question = "Does a made-up sign help?"
"##;

const CONCLUSION: &str = r##"outcome = "refuted"
learned = ["it did not help", "it was read"]
uncertain = "whether two help"
next = "try two"
"##;

const FINGERPRINT: &str = "b0da94dc5ca6a847a79cdf807a3fecd9f01e9daa0a9eda1d574b0a264615609b";

const EVERY_KEY: &str = r##"id = "E-001"
name = "Made-up reminder"
former_names = ["Made-up nudge"]
status = "closed"
goal = "made/up#12"
question = "Does a made-up reminder help?"
baseline = "no reminder"
change = "one reminding sentence"
friction = "made-up friction"
cases = ["first", "second"]
session_budget = 12
stop_rule = "stop after two failures"
outcome = "refuted"
learned = ["it did not help", "it was read"]
uncertain = "whether two help"
next = "try two"
design_fingerprint = "b0da94dc5ca6a847a79cdf807a3fecd9f01e9daa0a9eda1d574b0a264615609b"

[[earlier_closings]]
outcome = "supported"
learned = ["it seemed to help"]
uncertain = "whether it lasts"
next = "wait"
reopening_evidence = "it wore off"
sessions_used = 2

[[earlier_closings.trial_counts]]
arm = "original"
trials = 1
passes = 1
fails = 0
no_verdict = 0
sessions = 2

[earlier_closings.usage]
trials = 1
trials_without_usage = 0
input_tokens = 17

[parent]
id = "E-002"
relation = "contradicts"

[arms]
baseline = "plain"
changed = "reminded"
repeats = 3
compare_whole_arms = true
max_cases_flipped_to_fail = 1
"##;

fn every_thread_can_log() {
    static GLOBAL: Once = Once::new();
    GLOBAL.call_once(|| {
        tracing::subscriber::set_global_default(tracing_subscriber::registry()).unwrap();
    });
}

struct Checkout {
    dir: tempfile::TempDir,
    records: Records,
}

impl Checkout {
    fn new() -> Checkout {
        let dir = tempfile::tempdir().unwrap();
        let records = Records::of_checkout(dir.path());
        every_thread_can_log();
        Checkout { dir, records }
    }

    fn creates(&self, name: &str) -> Record {
        self.records
            .create(&New {
                name: name.to_owned(),
                question: String::from("Does it help?"),
                goal: "#12".parse().unwrap(),
                parent: None,
                targets: None,
            })
            .unwrap()
    }

    fn holds(&self, file: &str, text: &str) -> PathBuf {
        let directory = self.dir.path().join("experiments");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(file);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn refusal(&self) -> String {
        self.records.all().unwrap_err().to_string()
    }
}

fn concludes(record: &mut Record) {
    record.outcome = Some(Outcome::Refuted);
    record.learned = vec!["it did not help".into(), "it was read".into()];
    record.uncertain = Some("whether two help".into());
    record.next = Some("try two".into());
}

fn designed() -> Design {
    Design {
        baseline: Some(String::from("no reminder")),
        change: Some(String::from("one reminding sentence")),
        session_budget: Some(12),
        stop_rule: Some(String::from("stop after two failures")),
        ..Design::default()
    }
}

fn closing() -> Closing {
    Closing {
        outcome: String::from("refuted"),
        learned: vec![String::from("it did not help")],
        uncertain: String::from("whether two help"),
        next: String::from("try two"),
    }
}

#[derive(Clone, Default)]
struct Transitions(Arc<Mutex<Vec<BTreeMap<String, String>>>>);

struct Fields<'a>(&'a mut BTreeMap<String, String>);

impl Visit for Fields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.0.insert(field.name().to_owned(), value.to_owned());
    }
}

impl<S: tracing::Subscriber> Layer<S> for Transitions {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        if event.metadata().name() == "transition" {
            let mut fields = BTreeMap::new();
            event.record(&mut Fields(&mut fields));
            self.0.lock().unwrap().push(fields);
        }
    }
}

#[test]
fn records_are_numbered_from_one_and_a_new_one_follows_the_highest() {
    let checkout = Checkout::new();
    assert_eq!(checkout.records.all().unwrap(), []);
    let first = checkout.creates("First");
    assert_eq!(first.title(), "First (E-001)");
    assert_eq!(first.status(), State::Open);
    assert_eq!(checkout.creates("Second").title(), "Second (E-002)");
    let third = checkout.creates("Third");
    assert_eq!(third.id().to_string(), "E-003");
    assert_eq!(checkout.records.read(third.id()).unwrap(), third);
}

#[test]
fn new_ones_made_at_once_each_get_an_id_of_their_own() {
    let checkout = Checkout::new();
    std::thread::scope(|scope| {
        for n in 0..8 {
            let checkout = &checkout;
            scope.spawn(move || checkout.creates(&format!("Made-up {n}")));
        }
    });
    let names: std::collections::BTreeSet<String> = checkout
        .records
        .all()
        .unwrap()
        .into_iter()
        .map(|record| record.name)
        .collect();
    assert_eq!(names.len(), 8, "{names:?}");
}

#[test]
fn a_blank_field_or_a_name_over_two_lines_is_refused_and_writes_nothing() {
    let checkout = Checkout::new();
    for (name, question, says) in [
        (" ", "Does it help?", "the name is blank"),
        ("Made-up", "", "the question is blank"),
        ("Made\nup", "Does it help?", "give it on one line"),
    ] {
        let refused = checkout
            .records
            .create(&New {
                name: name.to_owned(),
                question: question.to_owned(),
                goal: "#12".parse().unwrap(),
                parent: None,
                targets: None,
            })
            .unwrap_err()
            .to_string();
        assert!(refused.contains(says), "{refused}");
    }
    assert_eq!(checkout.records.all().unwrap(), []);
}

#[test]
fn every_key_is_read_and_written_back_as_it_was() {
    let checkout = Checkout::new();
    checkout.holds("E-002.toml", PARENT);
    let running = EVERY_KEY
        .replace("\"closed\"", "\"running\"")
        .replace(CONCLUSION, "");
    let path = checkout.holds("E-001.toml", &running);
    let mut read = checkout.records.all().unwrap().remove(0);
    let parent = read.parent.clone().unwrap();
    assert_eq!(parent.relation, Relation::Contradicts);
    assert_eq!(
        read.arms.clone().unwrap().max_cases_flipped_to_fail,
        Some(1)
    );
    concludes(&mut read);
    let closed = checkout.records.transition(read, Event::Close).unwrap();
    let written = std::fs::read_to_string(path).unwrap();
    let table = |text: &str| text.parse::<toml::Table>().unwrap();
    assert_eq!(table(&written), table(EVERY_KEY));
    assert_eq!(checkout.records.all().unwrap()[0], closed);
}

#[test]
fn an_unknown_key_is_refused_wherever_it_stands_with_the_file_and_the_keys_there_are() {
    for (known, unknown, offered) in [
        ("passes", "pass", "`passes`"),
        ("stop_rule", "stop_rul", "`stop_rule`"),
        ("relation", "relashun", "`relation`"),
        ("repeats", "repeat", "`repeats`"),
        ("reopening_evidence", "evidence", "`reopening_evidence`"),
    ] {
        let checkout = Checkout::new();
        checkout.holds(
            "E-001.toml",
            &EVERY_KEY.replace(&format!("\n{known} ="), &format!("\n{unknown} =")),
        );
        let refused = checkout.refusal();
        for part in [
            "experiments/E-001.toml",
            "removing or respelling",
            &format!("unknown field `{unknown}`"),
            offered,
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }
}

#[test]
fn a_status_the_machine_does_not_have_is_refused_with_the_ones_it_has() {
    let checkout = Checkout::new();
    checkout.holds("E-001.toml", &EVERY_KEY.replace("\"closed\"", "\"done\""));
    let refused = checkout.refusal();
    assert!(refused.contains("open, running, closed"), "{refused}");
}

#[test]
fn a_file_named_otherwise_than_its_id_is_refused() {
    let checkout = Checkout::new();
    let path = checkout.holds("E-003.toml", EVERY_KEY);
    let refused = checkout.refusal();
    assert!(refused.contains("says its id is E-001"), "{refused}");
    std::fs::remove_file(path).unwrap();
    checkout.holds("reminder.toml", EVERY_KEY);
    let refused = checkout.refusal();
    assert!(refused.contains("rename it to its id"), "{refused}");
}

#[test]
fn a_transition_is_written_and_logged_once_and_a_refused_one_is_neither() {
    let checkout = Checkout::new();
    let seen = Transitions::default();
    let subscriber = tracing_subscriber::registry().with(seen.clone());
    let open = checkout.creates("Made-up");
    let path = checkout.records.path(open.id());
    tracing::subscriber::with_default(subscriber, || {
        let undesigned = checkout
            .records
            .transition(open.clone(), Event::Start)
            .unwrap_err()
            .to_string();
        assert!(undesigned.contains("--stop-rule"), "{undesigned}");
        let running = checkout.records.start(open.id(), designed()).unwrap();
        assert_eq!(running.status(), State::Running);
        assert_eq!(checkout.records.read(open.id()).unwrap(), running);
        let designed = std::fs::read(&path).unwrap();
        let mut half_said = running.clone();
        half_said.outcome = Some(Outcome::Refuted);
        half_said.learned = vec![String::from("it did not help"), String::from(" ")];
        half_said.next = Some(String::from("try two"));
        for (record, flags) in [
            (running, "--outcome, --learned, --uncertain, --next:"),
            (half_said, "blank: --learned, --uncertain:"),
        ] {
            let unsaid = checkout
                .records
                .transition(record, Event::Close)
                .unwrap_err()
                .to_string();
            assert!(unsaid.contains(flags), "{flags}: {unsaid}");
            assert_eq!(std::fs::read(&path).unwrap(), designed);
        }
        checkout.records.close(open.id(), &closing(), &[]).unwrap();
        let before = std::fs::read(&path).unwrap();
        let refused = checkout
            .records
            .transition(open, Event::Start)
            .unwrap_err()
            .to_string();
        assert_eq!(refused, "E-001: experiment: cannot start while closed");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    });
    let logged: Vec<String> = seen
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|fields| {
            ["machine", "id", "from", "event", "to"]
                .map(|field| fields[field].as_str())
                .join(" ")
        })
        .collect();
    assert_eq!(
        logged,
        [
            "experiment E-001 open start running",
            "experiment E-001 running close closed",
        ]
    );
}

#[test]
fn a_blank_or_zero_field_is_as_good_as_missing_in_a_flag_and_in_the_file() {
    let checkout = Checkout::new();
    let id = checkout.creates("Made-up").id();
    let path = checkout.records.path(id);
    let blank = || Some(String::from(" "));
    let refused = |design: Design| {
        let before = std::fs::read(&path).unwrap();
        let refused = checkout.records.start(id, design).unwrap_err().to_string();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        refused
    };
    let everything_blank = refused(Design {
        baseline: blank(),
        change: blank(),
        session_budget: Some(0),
        stop_rule: blank(),
        cases: vec![String::from("first"), String::from(" ")],
        baseline_arm: blank(),
        changed_arm: blank(),
        repeats: Some(0),
    });
    for flag in [
        "--baseline (",
        "--change (",
        "--session-budget (",
        "--stop-rule (",
        "--case (",
        "--baseline-arm (",
        "--changed-arm (",
        "--repeats (",
    ] {
        assert_eq!(
            everything_blank.matches(flag).count(),
            1,
            "{flag}: {everything_blank}"
        );
    }
    let open = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!(
            "{open}change = \"\"\n[arms]\nbaseline = \"\"\nchanged = \"reminded\"\nrepeats = 3\n"
        ),
    )
    .unwrap();
    let blank_in_file = refused(Design {
        change: None,
        ..designed()
    });
    assert!(blank_in_file.contains("--change ("), "{blank_in_file}");
    assert!(
        blank_in_file.contains("--baseline-arm ("),
        "{blank_in_file}"
    );
    assert!(
        !blank_in_file.contains("--changed-arm ("),
        "{blank_in_file}"
    );
}

#[test]
fn a_flag_changes_its_own_field_of_the_arms_and_keeps_the_rest() {
    let checkout = Checkout::new();
    checkout.holds("E-002.toml", PARENT);
    let open = EVERY_KEY
        .replace("\"closed\"", "\"open\"")
        .replace(CONCLUSION, "");
    checkout.holds("E-001.toml", &open);
    let mut expected = checkout.records.all().unwrap().remove(0);
    let started = checkout
        .records
        .start(
            expected.id(),
            Design {
                changed_arm: Some(String::from("nudged")),
                ..Design::default()
            },
        )
        .unwrap();
    assert_eq!(started.status(), State::Running);
    expected.arms.as_mut().unwrap().changed = String::from("nudged");
    assert_eq!(started.arms, expected.arms);
    assert_eq!(started.cases, expected.cases);
    assert_eq!(started.baseline, expected.baseline);
}

impl Checkout {
    fn asks(&self, name: &str, question: &str) -> Record {
        self.records
            .create(&New {
                name: name.to_owned(),
                question: question.to_owned(),
                goal: "#12".parse().unwrap(),
                parent: None,
                targets: None,
            })
            .unwrap()
    }

    fn finds(&self, words: &str) -> Vec<(String, Matched)> {
        self.records
            .find(words)
            .unwrap()
            .into_iter()
            .map(|found| (found.record.id().to_string(), found.matched))
            .collect()
    }

    fn finds_ids(&self, words: &str) -> Vec<String> {
        self.finds(words).into_iter().map(|(id, _)| id).collect()
    }
}

#[test]
fn a_renamed_record_keeps_its_file_and_every_name_in_order_and_is_found_by_the_first() {
    let checkout = Checkout::new();
    let id = checkout.creates("First name").id();
    checkout.records.rename(id, " Second name ").unwrap();
    let renamed = checkout.records.rename(id, "Third").unwrap();
    assert_eq!(renamed.title(), "Third (E-001)");
    assert_eq!(renamed.former_names, ["First name", "Second name"]);
    assert_eq!(checkout.records.all().unwrap(), [renamed]);
    assert!(checkout.records.path(id).ends_with("E-001.toml"));
    assert_eq!(
        checkout.finds("first NAME"),
        [(
            String::from("E-001"),
            Matched::FormerName(String::from("First name"))
        )]
    );
}

#[test]
fn a_name_another_record_has_or_had_is_refused_to_a_new_and_to_a_renamed_one() {
    let checkout = Checkout::new();
    let first = checkout.creates("Old").id();
    checkout.records.rename(first, "Current").unwrap();
    let second = checkout.creates("Other").id();
    let before = checkout.records.all().unwrap();
    for (name, says) in [
        ("oLD ", "Current (E-001) once had the name \"oLD\""),
        ("current", "Current (E-001) has the name \"current\""),
    ] {
        let new = New {
            name: name.to_owned(),
            question: String::from("Does it help?"),
            goal: "#12".parse().unwrap(),
            parent: None,
            targets: None,
        };
        for refused in [
            checkout.records.create(&new).unwrap_err().to_string(),
            checkout
                .records
                .rename(second, name)
                .unwrap_err()
                .to_string(),
        ] {
            for part in [says, "relate to it instead", "--extends E-001"] {
                assert!(refused.contains(part), "{part}: {refused}");
            }
        }
    }
    assert_eq!(checkout.records.all().unwrap(), before);
}

#[test]
fn an_experiment_on_a_targeted_friction_must_follow_from_one_that_targets_it() {
    let checkout = Checkout::new();
    let creates = |name: &str, friction: &str, extends: Option<&str>| {
        checkout.records.create(&New {
            name: name.to_owned(),
            question: String::from("Does it help?"),
            goal: "#12".parse().unwrap(),
            parent: extends.map(|id| Parent {
                id: id.parse().unwrap(),
                relation: Relation::Extends,
            }),
            targets: Some(Targeted {
                friction: friction.to_owned(),
                baseline: String::from("made-up counts"),
            }),
        })
    };
    let first = creates("First", "command:1a2b3c4d", None).unwrap();
    assert_eq!(first.friction.as_deref(), Some("command:1a2b3c4d"));
    assert_eq!(first.baseline.as_deref(), Some("made-up counts"));
    creates("Other", "detour:sleep-poll", None).unwrap();
    for unrelated in [None, Some("E-002")] {
        let refused = creates("Again", "command:1a2b3c4d", unrelated)
            .unwrap_err()
            .to_string();
        for part in [
            "First (E-001) already targets command:1a2b3c4d",
            "--replaces E-001",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }
    creates("Second", "command:1a2b3c4d", Some("E-001")).unwrap();
    creates("Third", "command:1a2b3c4d", Some("E-003")).unwrap();
}

#[test]
fn a_record_may_take_back_its_own_name_but_not_a_blank_an_unchanged_or_a_split_one() {
    let checkout = Checkout::new();
    let id = checkout.creates("Old").id();
    checkout.records.rename(id, "New").unwrap();
    let back = checkout.records.rename(id, "Old").unwrap();
    assert_eq!(back.former_names, ["Old", "New"]);
    for (name, says) in [
        (" ", "the name is blank"),
        ("Old", "Old (E-001) already has that name"),
        ("Made\nup", "give it on one line"),
    ] {
        let refused = checkout.records.rename(id, name).unwrap_err().to_string();
        assert!(refused.contains(says), "{refused}");
    }
    let missing = checkout.records.rename("E-009".parse().unwrap(), "Any");
    assert!(missing.unwrap_err().to_string().contains("E-009"));
    assert_eq!(checkout.records.read(id).unwrap(), back);
}

#[test]
fn one_word_finds_a_record_by_part_of_its_name_or_by_its_question_alone() {
    let checkout = Checkout::new();
    checkout.asks("issue wording test", "Does it help?");
    checkout.asks("Made-up sign", "Is a reminder read?");
    assert_eq!(checkout.finds_ids("wording"), ["E-001"]);
    assert_eq!(checkout.finds_ids("WORD, rewritten"), ["E-001"]);
    assert_eq!(
        checkout.finds("reminder"),
        [(
            String::from("E-002"),
            Matched::Question(String::from("Is a reminder read?"))
        )]
    );
    assert_eq!(checkout.finds("nothing similar"), []);
    assert_eq!(checkout.finds("he"), []);
    assert_eq!(checkout.finds_ids("it"), ["E-001"]);
    let blank = checkout.records.find(" ").unwrap_err().to_string();
    assert!(blank.contains("the search is blank"), "{blank}");
}

#[test]
fn the_best_match_is_a_whole_name_then_the_most_words_then_name_former_name_and_question() {
    let checkout = Checkout::new();
    checkout.asks("Alpha", "Does a sign help?");
    let renamed = checkout.asks("Old sign", "Does beta help?").id();
    checkout.records.rename(renamed, "Bravo").unwrap();
    checkout.asks("A longer sign", "Does it help?");
    checkout.asks("Sign", "Does it help?");
    checkout.asks("Gamma", "Does a gamma sign beat beta?");
    assert_eq!(
        checkout.finds_ids("sign"),
        ["E-004", "E-003", "E-002", "E-001", "E-005"]
    );
    assert_eq!(checkout.finds_ids("sign beta")[..2], ["E-005", "E-002"]);
}

#[test]
fn a_finding_is_searched_after_the_question_and_still_after_a_reopen_set_it_aside() {
    let checkout = Checkout::new();
    let closed = checkout.asks("Alpha", "Does it help?").id();
    checkout.asks("Bravo", "Is a lantern read?");
    let finding = String::from("Every lantern was ignored.");
    let closing = Closing {
        outcome: String::from("refuted"),
        learned: vec![String::from("Nobody minded."), finding.clone()],
        uncertain: String::from("nothing"),
        next: String::from("nothing"),
    };
    checkout.records.close(closed, &closing, &[]).unwrap();
    assert_eq!(checkout.finds_ids("lantern"), ["E-002", "E-001"]);
    assert_eq!(
        checkout.finds("ignored"),
        [(String::from("E-001"), Matched::Finding(finding.clone()))]
    );
    checkout.records.reopen(closed, "a new count").unwrap();
    assert_eq!(
        checkout.finds("ignored"),
        [(String::from("E-001"), Matched::EarlierFinding(finding))]
    );
}

const DESIGN_EDITS: [(&str, &str); 14] = [
    ("Does a made-up reminder help?", "Does a made-up sign help?"),
    ("no reminder", "an old reminder"),
    ("one reminding sentence", "two reminding sentences"),
    ("made-up friction", "another friction"),
    ("\"second\"", "\"third\""),
    ("    \"second\",\n", ""),
    ("session_budget = 12", "session_budget = 13"),
    ("session_budget = 12\n", ""),
    ("after two failures", "after three failures"),
    ("\"plain\"", "\"bare\""),
    ("\"reminded\"", "\"nudged\""),
    ("repeats = 3", "repeats = 4"),
    ("compare_whole_arms = true", "compare_whole_arms = false"),
    ("flipped_to_fail = 1", "flipped_to_fail = 2"),
];

fn edited(text: &str, from: &str, to: &str) -> String {
    assert_eq!(text.matches(from).count(), 1, "{from}: {text}");
    text.replace(from, to)
}

impl Checkout {
    fn started(&self) -> String {
        self.holds("E-002.toml", PARENT);
        let open = EVERY_KEY
            .replace("\"closed\"", "\"open\"")
            .replace(CONCLUSION, "")
            .replace(FINGERPRINT, "stale");
        let path = self.holds("E-001.toml", &open);
        self.records
            .start("E-001".parse().unwrap(), Design::default())
            .unwrap();
        std::fs::read_to_string(path).unwrap()
    }
}

#[test]
fn a_hand_edit_to_any_part_of_a_started_design_is_refused_with_both_ways_out() {
    let checkout = Checkout::new();
    let running = checkout.started();
    checkout
        .records
        .close("E-001".parse().unwrap(), &closing(), &[])
        .unwrap();
    let path = checkout.records.path("E-001".parse().unwrap());
    let closed = std::fs::read_to_string(path).unwrap();
    for (status, text) in [("running", &running), ("closed", &closed)] {
        for (from, to) in DESIGN_EDITS {
            checkout.holds("E-001.toml", &edited(text, from, to));
            let refused = checkout.refusal();
            assert_eq!(refused.lines().count(), 1, "{refused}");
            for part in [
                &format!("Made-up reminder (E-001) is {status}, but its design"),
                "Reopen it:",
                "experiment reopen E-001",
                "experiment start E-001",
                "start a new experiment that replaces it",
                "experiment new with --replaces E-001",
            ] {
                assert!(refused.contains(part), "{from}: {part}: {refused}");
            }
            assert_eq!(
                refused.contains("close it with experiment close"),
                status == "running",
                "{refused}"
            );
        }
    }
}

#[test]
fn a_started_record_may_be_renamed_and_laid_out_otherwise_by_hand() {
    let checkout = Checkout::new();
    let running = checkout.started();
    for (from, to) in [
        ("name = \"Made-up reminder\"", "name = \"Another name\""),
        ("\"Made-up nudge\"", "\"Made-up nudge\", \"Older\""),
        ("made/up#12", "made/up#13"),
        ("\"contradicts\"", "\"extends\""),
        ("\"no reminder\"", "'no reminder'"),
        ("\"plain\"", "\"\"\"plain\"\"\""),
        ("change = ", "\n# made up\n\nchange   =   "),
    ] {
        checkout.holds("E-001.toml", &edited(&running, from, to));
        checkout.records.all().unwrap();
    }
    let (keys, tables) = running.split_once("\n[parent]").unwrap();
    let (parent, arms) = tables.split_once("\n[arms]").unwrap();
    let mut keys: Vec<String> = keys
        .parse::<toml::Table>()
        .unwrap()
        .into_iter()
        .map(|(key, value)| format!("{key} = {value}\n"))
        .collect();
    keys.reverse();
    let mut arms: Vec<&str> = arms.trim().lines().collect();
    arms.reverse();
    let reordered = format!(
        "{}[arms]\n{}\n[parent]{parent}",
        keys.concat(),
        arms.join("\n")
    );
    checkout.holds("E-001.toml", &reordered);
    let read = checkout.records.all().unwrap().remove(0);
    checkout.holds("E-001.toml", &running);
    assert_eq!(checkout.records.all().unwrap()[0], read);
}

#[test]
fn an_open_record_is_free_to_edit_and_each_start_fingerprints_it_afresh() {
    let checkout = Checkout::new();
    let id = "E-001".parse().unwrap();
    let running = checkout.started();
    let line = |text: &str| {
        text.lines()
            .find(|line| line.starts_with("design_fingerprint"))
            .map(ToOwned::to_owned)
    };
    assert_eq!(
        line(&running).unwrap(),
        format!("design_fingerprint = \"{FINGERPRINT}\"")
    );
    let reopened = edited(&running, "\"running\"", "\"open\"");
    let path = checkout.holds(
        "E-001.toml",
        &edited(&reopened, "session_budget = 12", "session_budget = 13"),
    );
    checkout.records.all().unwrap();
    checkout.records.start(id, Design::default()).unwrap();
    let again = std::fs::read_to_string(&path).unwrap();
    assert_ne!(line(&again), line(&running));

    checkout.records.close(id, &closing(), &[]).unwrap();
    checkout.records.reopen(id, "it wore off again").unwrap();
    assert_eq!(line(&std::fs::read_to_string(&path).unwrap()), None);

    let stale = edited(&again, "\"running\"", "\"open\"");
    checkout.holds(
        "E-001.toml",
        &edited(&stale, "session_budget = 13", "session_budget = 14"),
    );
    checkout.records.close(id, &closing(), &[]).unwrap();
    assert_eq!(line(&std::fs::read_to_string(&path).unwrap()), None);
}

#[test]
fn a_reopen_moves_the_closing_behind_the_earlier_ones_and_changes_nothing_else() {
    let checkout = Checkout::new();
    checkout.holds("E-002.toml", PARENT);
    checkout.holds("E-001.toml", EVERY_KEY);
    let id = "E-001".parse().unwrap();
    let mut expected = checkout.records.read(id).unwrap();
    let reopened = checkout.records.reopen(id, " two did help\n").unwrap();
    assert_eq!(reopened.status(), State::Open);
    assert_eq!(checkout.records.read(id).unwrap(), reopened);
    expected.earlier_closings.push(EarlierClosing {
        outcome: Outcome::Refuted,
        learned: vec!["it did not help".into(), "it was read".into()],
        uncertain: String::from("whether two help"),
        next: String::from("try two"),
        reopening_evidence: String::from("two did help"),
        trial_counts: Vec::new(),
        sessions_used: None,
        usage: None,
        too_easy: None,
    });
    expected.outcome = None;
    expected.learned.clear();
    expected.uncertain = None;
    expected.next = None;
    let table = |record: &Record| {
        let mut table = toml::Table::try_from(record).unwrap();
        table.remove("status");
        table.remove("design_fingerprint");
        table
    };
    assert_eq!(table(&reopened), table(&expected));
}

#[test]
fn no_transition_forgets_an_earlier_closing() {
    let checkout = Checkout::new();
    let id = checkout.creates("Made-up").id();
    checkout.records.close(id, &closing(), &[]).unwrap();
    let forgets = |record: Record, event: Event| {
        let path = checkout.records.path(id);
        let before = std::fs::read(&path).unwrap();
        let refused = checkout
            .records
            .transition(record, event)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("Records::reopen"), "{refused}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    };
    let mut cleared = checkout.records.read(id).unwrap();
    cleared.outcome = None;
    cleared.learned.clear();
    cleared.uncertain = None;
    cleared.next = None;
    forgets(cleared, Event::Reopen);
    let mut reopened = checkout.records.reopen(id, "two did help").unwrap();
    reopened.earlier_closings.clear();
    concludes(&mut reopened);
    forgets(reopened, Event::Close);
}
