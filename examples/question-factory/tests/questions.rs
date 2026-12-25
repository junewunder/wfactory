#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use test_services::command_in_world;

const FACTORY: &str = env!("CARGO_BIN_EXE_question-factory");
const MONEY: &str = "pub fn parse_price(text: &str) -> Option<u64> {\n    text.parse().ok()\n}\n";
const TILL: &str = "pub fn total(text: &str) -> u64 {\n    parse_price(text).unwrap_or(0)\n}\n";
const ASKS: &str = "What does the till do with text that is no price?";

const WORKER: &str = r#"#!/bin/bash
set -eu
say() { eval "$WF_SUBMIT --outcome $1 --report \"\$2\""; exit 0; }
asks_for() { eval "$WF_SUBMIT --outcome fix --finding \"new: \$1\""; exit 0; }
name=$(grep -o 'questions/[a-z-]*\.toml' "$WF_PROMPT_FILE" | head -1 | sed 's,questions/,,; s,\.toml,,')
kind=session
if grep -q 'You are reviewing this work' "$WF_PROMPT_FILE"; then kind=review; fi
round=1
while [ -e "$ROOT/seen/$name.$kind.$round" ]; do round=$((round + 1)); done
cp "$WF_PROMPT_FILE" "$ROOT/seen/$name.$kind.$round"
if [ "$kind" = review ]; then
  if [ -e "$ROOT/script/$name.fix.$round" ]; then asks_for "$(cat "$ROOT/script/$name.fix.$round")"; fi
  say pass 'each inferred claim follows'
fi
if [ -e "$ROOT/script/$name.cant" ]; then say cant "$(cat "$ROOT/script/$name.cant")"; fi
at=$(grep -o 'evidence from commit [0-9a-f]*' "$WF_PROMPT_FILE" | cut -d' ' -f4)
mkdir -p questions
sed "s/@AT@/$at/g" "$ROOT/script/$name.$round" > "questions/$name.toml"
gathered=.wf-gathered/smaller-questions.md
if [ -e "$gathered" ]; then
  cp "$gathered" "$ROOT/seen/$name.gathered"
  for smaller in $(grep -o '^# questions/[a-z-]*' "$gathered" | sed 's,# questions/,,'); do
    landed=$(sed -n "\,^# questions/$smaller\.toml,,\,^# questions/,p" "$gathered" | grep -o '^Landed at [0-9a-f]*' | cut -d' ' -f3 || true)
    sed -i "s/@$smaller@/$landed/g" "questions/$name.toml"
  done
fi
say done "wrote questions/$name.toml"
"#;

struct Shop {
    _dir: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
    origin: PathBuf,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(["-c", "user.name=synthetic", "-c", "user.email=s@localhost"])
        .args(["-c", "commit.gpgSign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

impl Shop {
    fn new(script: &[(&str, &str)]) -> Shop {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (repo, origin) = (root.join("repo"), root.join("origin.git"));
        for made in ["repo/src", "script", "seen"] {
            std::fs::create_dir_all(root.join(made)).unwrap();
        }
        git(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join(".gitignore"), ".wf/\n").unwrap();
        std::fs::write(repo.join("src/money.rs"), MONEY).unwrap();
        std::fs::write(repo.join("src/till.rs"), TILL).unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "a shop"]);
        git(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git(&repo, &["push", "-q", "-u", "origin", "main"]);
        for (name, text) in script {
            std::fs::write(root.join("script").join(name), text).unwrap();
        }
        let worker = WORKER.replace("$ROOT", root.to_str().unwrap());
        os::write_program(root.join("worker.sh"), worker).unwrap();
        Shop {
            _dir: dir,
            root,
            repo,
            origin,
        }
    }

    fn factory(&self, args: &[&str]) -> Value {
        let output = self.runs(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
    }

    fn runs(&self, args: &[&str]) -> Output {
        command_in_world("timeout", &self.root)
            .args(["--kill-after=10", "240", FACTORY, "--json"])
            .args(args)
            .current_dir(&self.repo)
            .env_remove("WF_STATE_DIR")
            .env_remove("WF_UNIT")
            .env_remove("WF_ATTEMPT")
            .env_remove("WF_EFFECT")
            .env("WF_USAGE_FILE", self.root.join("usage.json"))
            .env("WF_GITHUB_FILE", self.root.join("github.json"))
            .env("QUESTION_FACTORY_POLL_MS", "100")
            .env("QUESTION_FACTORY_WORKER", self.root.join("worker.sh"))
            .output()
            .unwrap()
    }

    fn ask_one(&self, name: &str) {
        let asks = format!("What about {name}?");
        self.add(&json!({"name": name, "asks": asks}), &asks);
        self.work();
    }

    fn add(&self, payload: &Value, asks: &str) {
        let payload = payload.to_string();
        let kind = ["--kind", "question", "--payload", &payload];
        self.factory(&[&["tracker", "add"], &kind[..], &[asks]].concat());
    }

    fn ask(&self, smaller: &[&str]) {
        let smaller: Vec<Value> = smaller
            .iter()
            .map(|name| json!({"name": name, "asks": format!("What about {name}?")}))
            .collect();
        let payload = json!({"name": "bad-prices", "asks": ASKS, "splits_into": smaller});
        self.add(&payload, ASKS);
        self.work();
    }

    fn asks_again(&self) -> usize {
        let before = self.states().len();
        self.factory(&["schedule", "run", "ask-again"]);
        self.states().len() - before
    }

    fn work(&self) {
        self.factory(&["lane", "--name", "t", "--idle", "200ms", "--until-empty"]);
    }

    fn change(&self, path: &str, text: &str) -> String {
        git(&self.repo, &["pull", "-q", "origin", "main"]);
        std::fs::write(self.repo.join(path), text).unwrap();
        git(&self.repo, &["add", "."]);
        git(&self.repo, &["commit", "-q", "-m", "a change"]);
        git(&self.repo, &["push", "-q", "origin", "main"]);
        git(&self.repo, &["rev-parse", "HEAD"])
    }

    fn unit(&self, id: i64) -> Value {
        let units = self.factory(&["tracker", "list"]);
        let units = units.as_array().unwrap();
        units.iter().find(|unit| unit["id"] == id).unwrap().clone()
    }

    fn states(&self) -> Vec<String> {
        let units = self.factory(&["tracker", "list"]);
        let mut states: Vec<(i64, String)> = units
            .as_array()
            .unwrap()
            .iter()
            .map(|unit| {
                let state = unit["state"].as_str().unwrap().to_owned();
                (unit["id"].as_i64().unwrap(), state)
            })
            .collect();
        states.sort();
        states.into_iter().map(|(_, state)| state).collect()
    }

    fn landed(&self, name: &str) -> (String, toml::Table) {
        let path = format!("questions/{name}.toml");
        let commit = git(
            &self.origin,
            &["log", "-1", "--format=%H", "main", "--", &path],
        );
        let text = git(&self.origin, &["show", &format!("main:{path}")]);
        (commit, toml::from_str(&text).unwrap())
    }

    fn records(&self) -> Vec<String> {
        git(
            &self.origin,
            &["ls-tree", "--name-only", "main", "questions/"],
        )
        .lines()
        .map(String::from)
        .collect()
    }

    fn seen(&self, name: &str) -> String {
        std::fs::read_to_string(self.root.join("seen").join(name))
            .unwrap_or_else(|error| panic!("{name}: {error}"))
    }

    fn sessions(&self, name: &str) -> usize {
        let kept = format!("{name}.session.");
        std::fs::read_dir(self.root.join("seen"))
            .unwrap()
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with(&kept)
            })
            .count()
    }

    fn checks_of_unit(&self, unit: i64) -> Vec<(String, String)> {
        self.factory(&["log", "--name", "check.ended", "--limit", "500"])
            .as_array()
            .unwrap()
            .iter()
            .map(|logged| &logged["fields"])
            .filter(|fields| fields["unit"] == unit)
            .map(|fields| {
                let text = |name: &str| fields[name].as_str().unwrap_or_default().to_owned();
                (text("check"), text("verdict"))
            })
            .collect()
    }
}

#[test]
fn a_unit_is_added_as_a_question_unasked_and_one_of_a_kind_with_no_program_is_refused() {
    let shop = Shop::new(&[]);
    let refused = shop.runs(&["tracker", "add", ASKS, "--kind", "qeustion"]);
    assert!(!refused.status.success(), "{refused:?}");
    let said = String::from_utf8(refused.stderr).unwrap();
    assert!(said.contains("its kinds are question"), "{said}");
    assert!(!shop.repo.join(".wf/state.db").exists());
    shop.factory(&["tracker", "add", ASKS]);
    assert_eq!(shop.unit(1)["kind"], "question");
}

fn record(asks: &str, claims: &str) -> String {
    format!("question = \"{asks}\"\ncommit = \"@AT@\"\n{claims}")
}

fn parsing() -> String {
    record(
        "What about parsing?",
        "[[observed]]\nname = \"reads\"\nsays = \"parse_price gives nothing for it\"\nevidence.quote = { path = \"src/money.rs\", lines = \"    text.parse().ok()\" }\n[[inferred]]\nname = \"refused\"\nsays = \"It is refused\"\nrests_on = [\"reads\"]\n",
    )
}

fn till() -> String {
    record(
        "What about till?",
        "[[observed]]\nname = \"zero\"\nsays = \"The till takes it as 0\"\nevidence.quote = { path = \"src/till.rs\", lines = \"    parse_price(text).unwrap_or(0)\" }\n",
    )
}

fn cites(name: &str, held_as: &str, says: &str) -> String {
    let record = if name == "zero" { "till" } else { "parsing" };
    format!(
        "[[cited]]\nname = \"{name}\"\nsays = \"{says}\"\nheld_as = \"{held_as}\"\nrecord = \"questions/{record}.toml\"\ncommit = \"@{record}@\"\nclaim = \"{name}\"\n"
    )
}

fn reads() -> String {
    cites("reads", "observed", "parse_price gives nothing for it")
}

fn refused(held_as: &str) -> String {
    cites("refused", held_as, "It is refused")
}

fn zero() -> String {
    cites("zero", "observed", "The till takes it as 0")
}

fn unknown(more: &str) -> String {
    format!("[[unknown]]\nsays = \"What is meant\"\nsettled_by = \"Asking the shop\"\n{more}\n")
}

#[test]
fn a_question_split_in_two_lands_three_records_and_cites_the_smaller_ones_where_they_landed() {
    let follows = "[[inferred]]\nname = \"sold\"\nsays = \"It is sold for nothing\"\nrests_on = [\"reads\", \"zero\"]\n";
    let answer = |claims: &[String]| record(ASKS, &claims.concat());
    let shop = Shop::new(&[
        ("parsing.1", &parsing()),
        ("till.1", &till()),
        (
            "bad-prices.1",
            &answer(&[refused("observed"), zero(), reads(), follows.into()]),
        ),
        ("bad-prices.2", &answer(&[reads(), zero(), follows.into()])),
    ]);
    shop.ask(&["parsing", "till"]);
    assert_eq!(shop.states(), ["done", "done", "done"]);
    assert_eq!(
        shop.records(),
        [
            "questions/bad-prices.toml",
            "questions/parsing.toml",
            "questions/till.toml"
        ]
    );
    let told = shop.seen("bad-prices.session.2");
    assert!(
        told.contains(
            "claim \"refused\" cites \"refused\" in questions/parsing.toml as observed, and that record holds it as inferred"
        ),
        "{told}"
    );
    let (_, whole) = shop.landed("bad-prices");
    let cited: Vec<(&str, &str, &str)> = whole["cited"]
        .as_array()
        .unwrap()
        .iter()
        .map(|claim| {
            let text = |name: &str| claim[name].as_str().unwrap();
            (text("record"), text("claim"), text("commit"))
        })
        .collect();
    let (parsing_at, _) = shop.landed("parsing");
    let (till_at, _) = shop.landed("till");
    assert_eq!(
        cited,
        [
            ("questions/parsing.toml", "reads", parsing_at.as_str()),
            ("questions/till.toml", "zero", till_at.as_str()),
        ]
    );
    let review = shop.seen("bad-prices.review.1");
    for words in [
        "For each [[inferred]] claim",
        ".wf-gathered/smaller-questions.md",
        "It is sold for nothing",
    ] {
        assert!(review.contains(words), "{words}: {review}");
    }
    git(&shop.repo, &["pull", "-q", "origin", "main"]);
    let checked = shop.factory(&["record", "check", "questions/bad-prices.toml"]);
    assert_eq!(checked["problems"], json!([]));
}

#[test]
fn a_smaller_question_that_got_stuck_is_an_unknown_of_the_record_or_the_record_does_not_land() {
    let without = record(ASKS, &zero());
    let with = format!(
        "{without}{}",
        unknown("left_by = \"questions/refunds.toml\"")
    );
    let shop = Shop::new(&[
        ("till.1", &till()),
        ("refunds.cant", "the refund service is not here"),
        ("bad-prices.1", &without),
        ("bad-prices.2", &with),
    ]);
    shop.ask(&["till", "refunds"]);
    assert_eq!(shop.states(), ["done", "done", "stuck"]);
    let gathered = shop.seen("bad-prices.gathered");
    assert!(
        gathered.contains("Got no answer: stuck: can't: the refund service is not here"),
        "{gathered}"
    );
    let told = shop.seen("bad-prices.session.2");
    assert!(
        told.contains("leaves out questions/refunds.toml, a smaller question that got no answer"),
        "{told}"
    );
    let verdict = |check: &str, verdict: &str| (check.to_owned(), verdict.to_owned());
    let checks = shop.checks_of_unit(1);
    assert_eq!(
        checks
            .iter()
            .filter(|(check, _)| check == "evidence" || check == "answers")
            .take(2)
            .collect::<Vec<_>>(),
        [&verdict("evidence", "pass"), &verdict("answers", "fail")],
        "the record that leaves it out is valid: {checks:?}"
    );
    assert_eq!(
        shop.records(),
        ["questions/bad-prices.toml", "questions/till.toml"]
    );
    let (_, whole) = shop.landed("bad-prices");
    assert_eq!(
        whole["unknown"][0]["left_by"].as_str(),
        Some("questions/refunds.toml")
    );
}

#[test]
fn two_smaller_answers_that_contradict_each_other_both_stay_cited_with_an_unknown_between_them() {
    let one_side = record(ASKS, &zero());
    let no_unknown = record(ASKS, &[refused("inferred"), zero()].concat());
    let both = format!(
        "{no_unknown}{}",
        unknown("between = [\"refused\", \"zero\"]")
    );
    let shop = Shop::new(&[
        ("parsing.1", &parsing()),
        ("till.1", &till()),
        ("bad-prices.1", &one_side),
        ("bad-prices.2", &no_unknown),
        (
            "bad-prices.fix.1",
            "refused and zero contradict each other, and no unknown is between them",
        ),
        ("bad-prices.3", &both),
    ]);
    shop.ask(&["parsing", "till"]);
    assert_eq!(shop.states(), ["done", "done", "done"]);
    assert_eq!(shop.sessions("bad-prices"), 3);
    let told = shop.seen("bad-prices.session.2");
    assert!(
        told.contains("cites nothing from questions/parsing.toml"),
        "{told}"
    );
    let review = shop.seen("bad-prices.review.1");
    assert!(
        review.contains("Where two of them contradict each other, both claims must be cited"),
        "{review}"
    );
    let told = shop.seen("bad-prices.session.3");
    assert!(
        told.contains("refused and zero contradict each other"),
        "{told}"
    );
    let (_, whole) = shop.landed("bad-prices");
    assert_eq!(whole["cited"].as_array().unwrap().len(), 2);
    assert_eq!(
        whole["unknown"][0]["between"].as_array().unwrap().len(),
        2,
        "{whole:?}"
    );
}

#[test]
fn a_question_that_names_one_record_twice_gets_stuck_before_any_smaller_one_is_asked() {
    let shop = Shop::new(&[]);
    shop.ask(&["till", "till"]);
    assert_eq!(shop.states(), ["stuck"]);
}

const TILL_NOW: &str = "pub fn total(text: &str) -> u64 {\n    parse_price(text).unwrap_or(1)\n}\n";

fn till_and_more() -> String {
    format!(
        "{}[[observed]]\nname = \"reads\"\nsays = \"It calls the parser\"\nevidence.quote = {{ path = \"src/till.rs\", lines = \"pub fn total(text: &str) -> u64 {{\" }}\n[[inferred]]\nname = \"free\"\nsays = \"It is sold for nothing\"\nrests_on = [\"zero\"]\n",
        till()
    )
}

fn zero_now(at: &str) -> String {
    format!(
        "[[observed]]\nname = \"one\"\nsays = \"The till takes it as 1\"\nat = \"{at}\"\nreplaces = [\"zero\"]\nevidence.quote = {{ path = \"src/till.rs\", lines = \"    parse_price(text).unwrap_or(1)\" }}\n"
    )
}

#[test]
fn a_change_asks_again_once_about_the_due_claims_only_and_keeps_what_they_said() {
    let shop = Shop::new(&[("till.1", &till_and_more())]);
    shop.ask_one("till");
    assert_eq!(shop.states(), ["done"]);
    let (_, before) = shop.landed("till");
    shop.change("src/rent.rs", "fn rent() {}\n");
    assert_eq!(shop.asks_again(), 0, "nothing cited changed");
    let changed = shop.change("src/till.rs", TILL_NOW);
    assert_eq!(shop.asks_again(), 1);
    assert_eq!(shop.asks_again(), 0, "the question is open");
    let asked = shop.unit(2);
    assert_eq!(asked["kind"], "question");
    let due: Vec<&str> = asked["payload"]["asks_again"]
        .as_array()
        .unwrap()
        .iter()
        .map(|due| due["claim"].as_str().unwrap())
        .collect();
    assert_eq!(due, ["free", "zero"]);
    let kept = git(&shop.origin, &["show", "main:questions/till.toml"]);
    let half = format!("{kept}\n{}", zero_now(&changed));
    let whole = format!(
        "{half}[[inferred]]\nname = \"paid\"\nsays = \"It is sold for 1\"\nrests_on = [\"one\"]\nreplaces = [\"free\"]\n"
    );
    for (round, record) in [("till.2", &half), ("till.3", &whole)] {
        std::fs::write(shop.root.join("script").join(round), record).unwrap();
    }
    shop.work();
    assert_eq!(shop.states(), ["done", "done"]);
    let told = shop.seen("till.session.2");
    for words in [
        "Claim \"zero\" is due: src/till.rs no longer holds",
        "Claim \"free\" is due: it rests on \"zero\"",
        "The till takes it as 0",
        &format!("Changed by {changed}: a change"),
    ] {
        assert!(told.contains(words), "{words}: {told}");
    }
    assert!(!told.contains("It calls the parser"), "{told}");
    let told = shop.seen("till.session.3");
    assert!(
        told.contains("claim \"free\" rests on \"zero\", which this record holds as replaced"),
        "{told}"
    );
    let review = shop.seen("till.review.2");
    assert!(review.contains("new ones replace them"), "{review}");
    let (_, after) = shop.landed("till");
    for kind in ["observed", "inferred"] {
        let (old, new) = (&before[kind], &after[kind]);
        let (old, new) = (old.as_array().unwrap(), new.as_array().unwrap());
        assert!(old.iter().all(|claim| new.contains(claim)), "{new:?}");
        assert_eq!(new.len(), old.len() + 1);
    }
    assert_eq!(shop.asks_again(), 0, "what replaced them holds");
}

#[test]
fn a_question_whose_change_is_undone_before_it_is_worked_finishes_without_a_session() {
    let shop = Shop::new(&[("till.1", &till())]);
    shop.ask_one("till");
    shop.change("src/till.rs", TILL_NOW);
    assert_eq!(shop.asks_again(), 1);
    shop.change("src/till.rs", TILL);
    shop.work();
    assert_eq!(shop.states(), ["done", "done"]);
    assert_eq!(shop.sessions("till"), 1);
    shop.change("src/till.rs", TILL_NOW);
    assert_eq!(shop.asks_again(), 1, "it changed again");
}

#[test]
fn a_dropped_question_is_not_asked_again_until_something_else_changes() {
    let shop = Shop::new(&[("till.1", &till_and_more())]);
    shop.ask_one("till");
    shop.change("src/till.rs", TILL_NOW);
    assert_eq!(shop.asks_again(), 1);
    shop.factory(&["tracker", "drop", "2", "--note", "it does not matter"]);
    assert_eq!(shop.asks_again(), 0);
    shop.change("src/till.rs", "// closed\n");
    assert_eq!(shop.asks_again(), 1);
}

#[test]
fn a_record_that_cites_a_due_claim_waits_until_the_record_it_cites_has_answered_again() {
    let shop = Shop::new(&[
        ("till.1", &till()),
        ("bad-prices.1", &record(ASKS, &zero())),
    ]);
    shop.ask(&["till"]);
    assert_eq!(shop.states(), ["done", "done"]);
    let changed = shop.change("src/till.rs", TILL_NOW);
    assert_eq!(shop.asks_again(), 2);
    let kept = |name: &str| {
        let shown = format!("main:questions/{name}.toml");
        git(&shop.origin, &["show", &shown])
    };
    let till = format!("{}\n{}", kept("till"), zero_now(&changed));
    std::fs::write(shop.root.join("script/till.2"), till).unwrap();
    let whole = format!(
        "{}\n[[cited]]\nname = \"one\"\nsays = \"The till takes it as 1\"\nheld_as = \"observed\"\nrecord = \"questions/till.toml\"\ncommit = \"@AT@\"\nclaim = \"one\"\nat = \"@AT@\"\nreplaces = [\"zero\"]\n",
        kept("bad-prices")
    );
    std::fs::write(shop.root.join("script/bad-prices.2"), whole).unwrap();
    shop.work();
    assert_eq!(shop.states(), ["done"; 4]);
    let told = shop.seen("bad-prices.session.2");
    assert!(
        told.contains("which has replaced that with \"one\""),
        "{told}"
    );
    assert_eq!(shop.asks_again(), 0);
}

#[test]
fn a_question_that_waits_for_a_dropped_one_is_worked_and_told_to_find_its_own_evidence() {
    for dropped_while_waited_for in [false, true] {
        let shop = Shop::new(&[
            ("till.1", &till()),
            ("bad-prices.1", &record(ASKS, &zero())),
        ]);
        shop.ask(&["till"]);
        let changed = shop.change("src/till.rs", TILL_NOW);
        assert_eq!(shop.asks_again(), 2);
        assert_eq!(shop.unit(4)["payload"]["waits_for"], json!([3]));
        if dropped_while_waited_for {
            std::fs::write(shop.root.join("script/till.cant"), "no way to tell").unwrap();
            shop.work();
            assert_eq!(shop.states(), ["done", "done", "stuck", "waiting"]);
            assert_eq!(shop.sessions("bad-prices"), 1);
        }
        shop.factory(&["tracker", "drop", "3", "--note", "it does not matter"]);
        let kept = git(&shop.origin, &["show", "main:questions/bad-prices.toml"]);
        let cited_again = format!(
            "{kept}\n{}at = \"@AT@\"\nreplaces = [\"zero\"]\n",
            zero()
                .replace("name = \"zero\"", "name = \"zero-again\"")
                .replace("@till@", "@AT@")
        );
        let whole = format!("{kept}\n{}", zero_now(&changed));
        for (round, record) in [("bad-prices.2", cited_again), ("bad-prices.3", whole)] {
            std::fs::write(shop.root.join("script").join(round), record).unwrap();
        }
        shop.work();
        assert_eq!(shop.states(), ["done", "done", "dropped", "done"]);
        let told = shop.seen("bad-prices.session.2");
        assert!(
            told.contains("write a claim with evidence of its own"),
            "{told}"
        );
        let told = shop.seen("bad-prices.session.3");
        assert!(
            told.contains("claim \"zero-again\" is new and already due"),
            "{told}"
        );
        assert_eq!(shop.sessions("bad-prices"), 3);
        let (_, landed) = shop.landed("bad-prices");
        assert_eq!(landed["observed"][0]["name"].as_str(), Some("one"));
        assert_eq!(shop.asks_again(), 0);
    }
}
