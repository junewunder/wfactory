use std::collections::BTreeMap;

use serde_json::Value;

use crate::{
    EXAMPLE_COMMIT, MONEY, TILL, World, absent, cited, inferred, only, quote, result, unknown,
};

const RENEWED_EXAMPLE: &str = include_str!("../../src/renewed_example.toml");
const RENEWED_AT: &str = "1111111111111111111111111111111111111111";
const CALL: &str = "    parse_price(text).unwrap_or(0)\n";
const CALLS: &str = "by = \"word\", for = \"parse_price\"";
const CALLS_FOUND: &str = "src/money.rs:1:pub fn parse_price(text: &str) -> Option<u64> {\nsrc/till.rs:2:    parse_price(text).unwrap_or(0)\n";

type Read = BTreeMap<String, (String, String)>;

impl World {
    fn due(&self, code: i32) -> Value {
        let output = self.run(&["--json", "record", "due", "--tip", "HEAD"]);
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn read(&self, name: &str) -> Read {
        let output = self.run(&["--json", "record", "due", "--tip", "HEAD"]);
        let said: Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
        let path = format!("questions/{name}.toml");
        let records = said["records"].as_array().unwrap();
        let record = records.iter().find(|record| record["record"] == path);
        let claims = record.unwrap()["claims"].as_object().unwrap();
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        claims
            .iter()
            .map(|(name, read)| (name.clone(), (text(&read["reads"]), text(&read["why"]))))
            .collect()
    }

    fn change(&self, path: &str, text: &str, subject: &str) -> String {
        self.write(path, text);
        self.git(&["add", "--all"]);
        self.git(&["commit", "-q", "-m", subject]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn renews(&self, record: &str, at: &str) -> Vec<String> {
        self.write("questions/till.toml", record);
        let output = self.run(&[
            "--json",
            "record",
            "renews",
            "questions/till.toml",
            "--at",
            at,
        ]);
        let said: Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
        serde_json::from_value(said["problems"].clone()).unwrap()
    }
}

fn all_kinds() -> String {
    [
        quote("calls", "src/till.rs", CALL),
        quote("parses", "src/money.rs", "    text.parse().ok()\n"),
        result("callers", CALLS, CALLS_FOUND),
        absent("no-tax", "by = \"text\", for = \"tax\""),
        inferred("first", &["calls"]),
        inferred("second", &["first", "parses"]),
        inferred("apart", &["parses", "no-tax"]),
    ]
    .concat()
}

#[track_caller]
fn reads(read: &Read, expected: &[(&str, &str)]) {
    let found: Vec<(&str, &str)> = read
        .iter()
        .map(|(name, (reads, _))| (name.as_str(), reads.as_str()))
        .collect();
    let mut expected = expected.to_vec();
    expected.sort();
    assert_eq!(found, expected, "{read:#?}");
}

#[track_caller]
fn says(read: &Read, claim: &str, words: &[&str]) {
    let (_, why) = &read[claim];
    for word in words {
        assert!(why.contains(word), "{word:?} not in {why}");
    }
}

#[test]
fn a_commit_that_touches_no_cited_line_makes_nothing_due() {
    let mut world = World::new();
    let till = world.land("till", &all_kinds());
    world.land(
        "shop",
        &cited("passed-on", "inferred", ("till", &till, "second")),
    );
    world.change("src/rent.rs", "fn rent() {}\n", "an unrelated file");
    world.change(
        "src/till.rs",
        &format!("use crate::money;\n\n{TILL}\nfn refund() {{}}\n"),
        "lines around the cited ones",
    );
    let said = world.due(0);
    assert_eq!(said["tip"], world.git(&["rev-parse", "HEAD"]));
    let names = [
        "calls", "parses", "callers", "no-tax", "first", "second", "apart",
    ];
    reads(&world.read("till"), &names.map(|name| (name, "current")));
    reads(&world.read("shop"), &[("passed-on", "current")]);
}

#[test]
fn quoted_lines_hold_wherever_they_stand_in_their_file_and_not_in_another() {
    let mut world = World::new();
    let second = "fn refund() {\n    0\n}\n";
    world.write("src/till.rs", &format!("{TILL}{second}"));
    world.commit = world.commit_all();
    world.land("till", &quote("total", "src/till.rs", TILL));
    world.change("src/till.rs", &format!("{second}{TILL}"), "swap the two");
    reads(&world.read("till"), &[("total", "current")]);
    let split = TILL.replace(CALL, &format!("\n{CALL}"));
    world.change("src/till.rs", &split, "a line between them");
    reads(&world.read("till"), &[("total", "due")]);
    world.change("src/till.rs", second, "take it out");
    world.change("src/total.rs", TILL, "put it elsewhere");
    let read = world.read("till");
    reads(&read, &[("total", "due")]);
    says(&read, "total", &["src/till.rs no longer holds"]);
}

#[test]
fn a_changed_quote_marks_its_claim_and_those_inferred_from_it_and_names_the_commit() {
    let mut world = World::new();
    world.land("till", &all_kinds());
    let before = format!("// checked\n{TILL}");
    world.change("src/till.rs", &before, "before it");
    let after = before.replace("unwrap_or(0)", "unwrap_or(1)");
    let changed = world.change("src/till.rs", &after, "bad text costs 1");
    world.change("src/till.rs", &format!("{after}// end\n"), "after it");
    world.due(1);
    let read = world.read("till");
    reads(
        &read,
        &[
            ("calls", "due"),
            ("callers", "due"),
            ("first", "due"),
            ("second", "due"),
            ("parses", "current"),
            ("no-tax", "current"),
            ("apart", "current"),
        ],
    );
    let by = format!("Changed by {changed}: bad text costs 1");
    says(&read, "calls", &["src/till.rs", CALL.trim_end(), &by]);
    says(&read, "first", &["rests on \"calls\""]);
    says(&read, "second", &["rests on \"first\""]);
    says(
        &read,
        "callers",
        &[
            "no longer finds:\n  src/till.rs:    parse_price(text).unwrap_or(0)",
            "now also finds:\n  src/till.rs:    parse_price(text).unwrap_or(1)",
        ],
    );
}

#[test]
fn a_change_made_on_a_merged_branch_is_named_and_not_its_merge() {
    let mut world = World::new();
    world.land("till", &quote("calls", "src/till.rs", CALL));
    world.git(&["checkout", "-q", "-b", "side"]);
    let changed = world.change(
        "src/till.rs",
        &TILL.replace("unwrap_or(0)", "unwrap_or(1)"),
        "on the side",
    );
    world.git(&["checkout", "-q", "trunk"]);
    world.change("src/till.rs", &format!("{TILL}\n\n\n// end\n"), "meanwhile");
    world.git(&["merge", "-q", "--no-ff", "-m", "merge the side", "side"]);
    let read = world.read("till");
    says(&read, "calls", &[&format!("{changed}: on the side")]);
}

#[test]
fn a_changed_quote_whose_commit_cannot_be_looked_up_says_so_and_not_that_there_is_none() {
    let mut world = World::new();
    world.land("till", &quote("calls", "src/till.rs", CALL));
    let costs = |cents: &str| TILL.replace("(0)", &format!("({cents})"));
    world.change("src/till.rs", &costs("1"), "costs 1");
    let blob = world.git(&["rev-parse", "HEAD:src/till.rs"]);
    world.change("src/till.rs", &costs("2"), "costs 2");
    says(&world.read("till"), "calls", &["costs 1"]);
    let object = world.repo.join(".git/objects").join(&blob[..2]);
    std::fs::remove_file(object.join(&blob[2..])).unwrap();
    let read = world.read("till");
    reads(&read, &[("calls", "due")]);
    says(&read, "calls", &["could not be looked up: git cat-file"]);
    assert!(!read["calls"].1.contains("No one commit"), "{read:#?}");
}

#[test]
fn a_claim_of_absence_is_due_when_its_search_finds_something_or_has_nowhere_to_look() {
    let mut world = World::new();
    let absent = [
        absent("no-tax", "by = \"text\", for = \"tax\""),
        absent(
            "till-parses-nothing",
            "by = \"text\", for = \".parse()\", within = [\"src/till.rs\"]",
        ),
    ];
    world.land("till", &absent.concat());
    world.change("src/tax.rs", "fn tax() {}\n", "add a tax");
    world.git(&["rm", "-q", "src/till.rs"]);
    world.git(&["commit", "-q", "-m", "close the till"]);
    let read = world.read("till");
    reads(&read, &[("no-tax", "due"), ("till-parses-nothing", "due")]);
    says(&read, "no-tax", &["now finds", "src/tax.rs:fn tax() {}"]);
    says(
        &read,
        "till-parses-nothing",
        &["cannot run any more", "\"src/till.rs\""],
    );
}

#[test]
fn a_claim_that_cannot_be_checked_reads_unknown_and_so_does_what_is_inferred_from_it() {
    let mut world = World::new();
    let landed = world.land("till", &all_kinds());
    let passed_on = cited("passed-on", "observed", ("till", &landed, "calls"));
    world.land("shop", &passed_on);
    let nowhere = world.record(&all_kinds()).replace(&landed, EXAMPLE_COMMIT);
    let nowhere = nowhere.replace(&world.commit, EXAMPLE_COMMIT);
    world.write("questions/nowhere.toml", &nowhere);
    world.write("questions/broken.toml", "question = 3\n");
    let never_held = quote("wrong", "src/till.rs", "    parse_price(text)\n");
    world.land("wrong", &never_held);
    world.change("src/till.rs", &format!("{TILL}// end\n"), "after it");
    let blob = world.git(&["rev-parse", "HEAD:src/till.rs"]);
    let object = world.repo.join(".git/objects").join(&blob[..2]);
    std::fs::remove_file(object.join(&blob[2..])).unwrap();
    let said = world.due(1);
    let read = world.read("till");
    reads(
        &read,
        &[
            ("calls", "unknown"),
            ("callers", "unknown"),
            ("no-tax", "unknown"),
            ("first", "unknown"),
            ("second", "unknown"),
            ("apart", "unknown"),
            ("parses", "current"),
        ],
    );
    says(&read, "first", &["\"calls\"", "cannot be checked"]);
    reads(&world.read("shop"), &[("passed-on", "unknown")]);
    let nowhere = world.read("nowhere");
    assert_eq!(nowhere.len(), 7);
    assert!(nowhere.values().all(|(reads, _)| reads == "unknown"));
    says(&nowhere, "parses", &["no commit in this repository"]);
    let wrong = world.read("wrong");
    reads(&wrong, &[("wrong", "unknown")]);
    says(&wrong, "wrong", &["does not hold at its own commit"]);
    let broken = &said["records"][0];
    assert_eq!(broken["record"], "questions/broken.toml");
    assert_eq!(broken["reads"], "unknown");
}

#[test]
fn a_tip_that_is_no_commit_is_not_called_current() {
    let world = World::new();
    for args in [
        &["record", "due"][..],
        &["record", "due", "--tip", "nowhere"],
    ] {
        assert_eq!(world.run(args).status.code(), Some(2));
    }
}

#[test]
fn a_cited_claim_is_due_with_the_claim_it_cites_and_when_that_was_replaced() {
    let mut world = World::new();
    let till = [
        quote("seen", "src/till.rs", CALL),
        quote("parses", "src/money.rs", "    text.parse().ok()\n"),
    ];
    let landed = world.land("till", &till.concat());
    let first = world.record(&till.concat());
    let from = |claim| ("till", landed.as_str(), claim);
    let shop = [
        cited("a", "observed", from("seen")),
        cited("b", "observed", from("parses")),
        inferred("so", &["a"]),
    ];
    world.land("shop", &shop.concat());
    let stands = CALL.replace("(0)", "(1)");
    let at = world.change("src/till.rs", &TILL.replace(CALL, &stands), "costs 1");
    let read = world.read("shop");
    reads(&read, &[("a", "due"), ("b", "current"), ("so", "due")]);
    says(&read, "a", &["\"seen\"", "questions/till.toml", "costs 1"]);
    let successor = quote("seen-now", "src/till.rs", &stands).replace(
        "evidence.quote",
        &format!("at = \"{at}\"\nreplaces = [\"seen\"]\nevidence.quote"),
    );
    let committed = world.git(&["show", "HEAD:questions/till.toml"]);
    assert_ne!(first, committed);
    world.change(
        "questions/till.toml",
        &format!("{committed}\n{successor}"),
        "answer again",
    );
    reads(
        &world.read("till"),
        &[("seen-now", "current"), ("parses", "current")],
    );
    let read = world.read("shop");
    reads(&read, &[("a", "due"), ("b", "current"), ("so", "due")]);
    says(&read, "a", &["has replaced that with \"seen-now\""]);
    world.commit = world.git(&["rev-parse", "HEAD"]);
    let old = cited("a", "observed", ("till", &world.commit, "seen"));
    only(
        &world.check(&old),
        &["claim \"a\"", "replaced by \"seen-now\"", "cite what"],
    );
}

fn renewed() -> (World, String, String) {
    let mut world = World::new();
    let example = RENEWED_EXAMPLE.replace(EXAMPLE_COMMIT, &world.commit);
    let mut landed: toml::Table = toml::from_str(&example).unwrap();
    for kind in ["observed", "inferred"] {
        let claims = landed[kind].as_array_mut().unwrap();
        claims.retain(|claim| claim.get("replaces").is_none());
    }
    std::fs::create_dir_all(world.repo.join("questions")).unwrap();
    let landed = toml::to_string(&landed).unwrap();
    world.change("questions/till.toml", &landed, "an answer");
    let stops = TILL.replace("unwrap_or(0)", "expect(\"a price\")");
    world.commit = world.change("src/till.rs", &stops, "stop at bad text");
    let example = example.replace(RENEWED_AT, &world.commit);
    (world, landed, example)
}

#[test]
fn the_renewed_record_shown_in_the_help_holds_and_replaces_what_was_due() {
    let (world, landed, example) = renewed();
    let help = world.run(&["record", "check", "--help"]);
    assert!(String::from_utf8_lossy(&help.stdout).contains(RENEWED_EXAMPLE.trim()));
    assert_eq!(world.check_text(&example), Vec::<String>::new());
    assert_eq!(world.renews(&example, &world.commit), Vec::<String>::new());
    let problems = world.renews(&landed, &world.commit);
    assert_eq!(problems.len(), 2, "{problems:#?}");
    assert!(problems[0].contains("nothing replaces claim \"falls-back-to-zero\""));
    assert!(problems[1].contains("nothing replaces claim \"sells-for-nothing\""));
    world.change("questions/till.toml", &example, "answer again");
    reads(
        &world.read("till"),
        &[
            ("stops-at-bad-text", "current"),
            ("sells-nothing", "current"),
        ],
    );
}

#[test]
fn a_record_asked_again_keeps_its_claims_and_replaces_only_those_that_are_due() {
    let (world, _, example) = renewed();
    let at = world.commit.clone();
    let reworded = example.replace("text that is no price as 0", "bad text as 0");
    only(
        &world.renews(&reworded, &at),
        &["\"falls-back-to-zero\"", "keep it word for word"],
    );
    let read_nowhere = example.replace(&format!("at = \"{at}\"\n"), "");
    only(
        &world.renews(&read_nowhere, &at),
        &["\"stops-at-bad-text\"", &format!("at = \"{at}\"")],
    );
    let asks_else = example.replace("question = \"What", "question = \"Why");
    only(&world.renews(&asks_else, &at), &["`question`"]);
    let more = format!(
        "{example}\n[[inferred]]\nname = \"more\"\nsays = \"More\"\nrests_on = [\"stops-at-bad-text\"]\nreplaces = [\"sells-nothing\"]\n"
    );
    only(
        &world.renews(&more, &at),
        &["\"sells-nothing\"", "leave it standing"],
    );
    let open = example.replace(
        "[[inferred]]\nname = \"sells-nothing\"\nsays = \"Something with a bad price is not sold\"\nrests_on = [\"stops-at-bad-text\"]\n",
        "[[unknown]]\nsays = \"What is sold\"\nsettled_by = \"Asking the shop\"\n",
    );
    assert_ne!(open, example);
    assert_eq!(world.renews(&open, &at), Vec::<String>::new());
    assert_eq!(world.check_text(&open), Vec::<String>::new());
}

#[test]
fn a_new_claim_that_is_already_due_does_not_replace_one_that_was() {
    let mut world = World::new();
    let shop = world.land("shop", &quote("seen", "src/till.rs", CALL));
    let cites = |name, commit: &str| cited(name, "observed", ("shop", commit, "seen"));
    world.land("till", &cites("a", &shop));
    let landed = world.git(&["show", "HEAD:questions/till.toml"]);
    let stands = CALL.replace("(0)", "(1)");
    let at = world.change("src/till.rs", &TILL.replace(CALL, &stands), "costs 1");
    let instead = |at: &str| format!("at = \"{at}\"\nreplaces = [\"a\"]\n");
    let again = |commit: &str, at: &str| {
        let cites = cites("a-again", commit);
        format!("{landed}\n{cites}{}", instead(at))
    };
    assert_eq!(world.check_text(&again(&at, &at)), Vec::<String>::new());
    let refused = [
        "claim \"a-again\" is new and already due",
        "costs 1",
        "evidence of its own from this commit",
        "[[unknown]] that `replaces`",
    ];
    only(&world.renews(&again(&at, &at), &at), &refused);
    let inferred = format!("{}{}", again(&at, &at), inferred("so", &["a-again"]));
    let problems = world.renews(&inferred, &at);
    assert_eq!(problems.len(), 2, "{problems:#?}");
    only(&problems[..1], &refused);
    only(
        &problems[1..],
        &["claim \"so\"", "\"a-again\"", "Rest it on"],
    );
    let own = quote("a-now", "src/till.rs", &stands)
        .replace("evidence.quote", &format!("{}evidence.quote", instead(&at)));
    let open = unknown("replaces = [\"a\"]");
    for holds in [own, open] {
        let record = format!("{landed}\n{holds}");
        assert_eq!(world.renews(&record, &at), Vec::<String>::new());
        assert_eq!(world.check_text(&record), Vec::<String>::new());
    }
    world.write("questions/till.toml", &landed);
    let shop_now = world.git(&["show", "HEAD:questions/shop.toml"]);
    let seen_now = quote("seen-now", "src/till.rs", &stands).replace(
        "evidence.quote",
        &format!("at = \"{at}\"\nreplaces = [\"seen\"]\nevidence.quote"),
    );
    let replaced = format!("{shop_now}\n{seen_now}");
    let later = world.change("questions/shop.toml", &replaced, "answer again");
    let before_that = again(&at, &later);
    assert_eq!(world.check_text(&before_that), Vec::<String>::new());
    only(
        &world.renews(&before_that, &later),
        &[
            "already due",
            "replaced that with \"seen-now\"",
            "Cite what replaced",
        ],
    );
}

#[test]
fn a_replaced_claim_stays_in_the_record_and_nothing_that_stands_rests_on_it() {
    let world = World::new();
    let seen = quote("seen", "src/money.rs", MONEY);
    let instead = |of: &str| unknown(&format!("replaces = [\"{of}\"]"));
    only(
        &world.check(&format!("{seen}{}", instead("sene"))),
        &["replaces \"sene\"", "no claim has that name"],
    );
    only(
        &world.check(&[seen.clone(), inferred("so", &["seen"]), instead("seen")].concat()),
        &["claim \"so\"", "rests on \"seen\"", "as replaced"],
    );
    let itself = format!("{}replaces = [\"so\"]\n", inferred("so", &["seen"]));
    only(
        &world.check(&format!("{seen}{itself}")),
        &["claim \"so\"", "replaces itself"],
    );
}
