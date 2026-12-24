#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod due;

use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::Value;
use test_services::command_in_world;

const EXAMPLE: &str = include_str!("../src/example.toml");
const SPLIT_EXAMPLE: &str = include_str!("../src/split_example.toml");
const EXAMPLE_COMMIT: &str = "0000000000000000000000000000000000000000";
const MONEY: &str = "pub fn parse_price(text: &str) -> Option<u64> {\n    text.parse().ok()\n        .filter(|cents| *cents > 0)\n}\n";
const TILL: &str = "pub fn total(text: &str) -> u64 {\n    parse_price(text).unwrap_or(0)\n}\n";

struct World {
    dir: tempfile::TempDir,
    repo: PathBuf,
    commit: String,
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().canonicalize().unwrap().join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let mut world = World {
            dir,
            repo,
            commit: String::new(),
        };
        world.git(&["init", "-q", "-b", "trunk"]);
        world.write("src/money.rs", MONEY);
        world.write("src/till.rs", TILL);
        world.commit = world.commit_all();
        world
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.repo.join(path), text).unwrap();
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(["-c", "user.name=synthetic", "-c", "user.email=s@localhost"])
            .args(["-c", "commit.gpgSign=false"])
            .args(args)
            .current_dir(&self.repo)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn commit_all(&self) -> String {
        self.git(&["add", "--all"]);
        self.git(&["commit", "-q", "-m", "synthetic"]);
        self.git(&["rev-parse", "HEAD"])
    }

    fn run(&self, args: &[&str]) -> Output {
        command_in_world(env!("CARGO_BIN_EXE_question-factory"), self.dir.path())
            .args(args)
            .current_dir(&self.repo)
            .env("WF_STATE_DIR", self.repo.join(".wf"))
            .output()
            .unwrap()
    }

    fn land(&mut self, name: &str, claims: &str) -> String {
        std::fs::create_dir_all(self.repo.join("questions")).unwrap();
        let record = self.record(claims);
        self.write(&format!("questions/{name}.toml"), &record);
        self.commit = self.commit_all();
        self.commit.clone()
    }

    fn check_text(&self, record: &str) -> Vec<String> {
        self.judge(record, &["check"])
    }

    fn answers(&self, claims: &str, split_into: &[&str]) -> Vec<String> {
        let at = format!("--at={}", self.commit);
        let asked = ["answers", "--asks=Where is a price parsed?", &at];
        self.judge(&self.record(claims), &[&asked[..], split_into].concat())
    }

    fn judge(&self, record: &str, command: &[&str]) -> Vec<String> {
        self.write("record.toml", record);
        let output = self.run(&[&["--json", "record"], command, &["record.toml"]].concat());
        let said: Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
        let problems: Vec<String> = serde_json::from_value(said["problems"].clone()).unwrap();
        let code = if problems.is_empty() { 0 } else { 1 };
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        problems
    }

    fn check(&self, claims: &str) -> Vec<String> {
        self.check_text(&self.record(claims))
    }

    fn record(&self, claims: &str) -> String {
        format!(
            "question = \"Where is a price parsed?\"\ncommit = \"{}\"\n{claims}",
            self.commit
        )
    }
}

fn quote(name: &str, path: &str, lines: &str) -> String {
    format!(
        "[[observed]]\nname = \"{name}\"\nsays = \"It is there\"\nevidence.quote = {{ path = \"{path}\", lines = '''\n{lines}''' }}\n"
    )
}

fn result(name: &str, search: &str, finds: &str) -> String {
    format!(
        "[[observed]]\nname = \"{name}\"\nsays = \"It is found\"\nevidence.result = {{ search = {{ {search} }}, finds = '''\n{finds}''' }}\n"
    )
}

fn absent(name: &str, search: &str) -> String {
    format!(
        "[[absent]]\nname = \"{name}\"\nsays = \"Nothing does this\"\nsearch = {{ {search} }}\n"
    )
}

fn inferred(name: &str, rests_on: &[&str]) -> String {
    format!("[[inferred]]\nname = \"{name}\"\nsays = \"It follows\"\nrests_on = {rests_on:?}\n")
}

fn cited(name: &str, held_as: &str, (record, commit, claim): (&str, &str, &str)) -> String {
    let says = match held_as {
        "observed" => "It is there",
        "absent" => "Nothing does this",
        _ => "It follows",
    };
    format!(
        "[[cited]]\nname = \"{name}\"\nsays = \"{says}\"\nheld_as = \"{held_as}\"\nrecord = \"questions/{record}.toml\"\ncommit = \"{commit}\"\nclaim = \"{claim}\"\n"
    )
}

fn unknown(more: &str) -> String {
    format!("[[unknown]]\nsays = \"Who sets it\"\nsettled_by = \"Asking the shop\"\n{more}\n")
}

fn seen_and_guessed() -> String {
    let seen = quote(
        "seen",
        "src/till.rs",
        "    parse_price(text).unwrap_or(0)\n",
    );
    format!("{seen}{}", inferred("guess", &["seen"]))
}

#[track_caller]
fn only(problems: &[String], words: &[&str]) {
    assert_eq!(problems.len(), 1, "{problems:#?}");
    for word in words {
        assert!(problems[0].contains(word), "{word:?} not in {problems:#?}");
    }
}

#[test]
fn the_record_shown_in_the_help_holds_in_the_repository_it_describes() {
    let world = World::new();
    let help = world.run(&["record", "check", "--help"]);
    assert!(String::from_utf8_lossy(&help.stdout).contains(EXAMPLE.trim()));
    assert_eq!(
        world.check_text(&EXAMPLE.replace(EXAMPLE_COMMIT, &world.commit)),
        Vec::<String>::new()
    );
}

#[test]
fn a_quote_that_is_not_in_the_file_at_the_commit_names_its_claim() {
    let world = World::new();
    let good = quote(
        "good",
        "src/till.rs",
        "    parse_price(text).unwrap_or(0)\n",
    );
    for bad in [
        "    parse_price(text).unwrap_or(1)\n",
        "parse_price(text)\n",
        "pub fn total(text: &str) -> u64 {\n}\n",
    ] {
        let problems = world.check(&format!("{good}{}", quote("bad", "src/till.rs", bad)));
        only(&problems, &["claim \"bad\"", "src/till.rs does not hold"]);
    }
    only(
        &world.check(&quote("blank", "src/till.rs", "\n")),
        &["claim \"blank\"", "quotes no text"],
    );
    for path in ["src/none.rs", "src", "../repo/src/till.rs"] {
        let problems = world.check(&quote("lost", path, "pub fn total(text: &str) -> u64 {\n"));
        only(&problems, &["claim \"lost\"", "no file at the commit"]);
    }
}

#[test]
fn evidence_is_read_at_the_commit_and_not_in_the_working_files() {
    let world = World::new();
    let old = quote("old", "src/till.rs", "    parse_price(text).unwrap_or(0)\n");
    let new = quote("new", "src/till.rs", "    0\n");
    let gone = absent("no-tax", "by = \"text\", for = \"tax\"");
    world.write("src/till.rs", "    0\n");
    world.write("src/tax.rs", "fn tax() {}\n");
    world.commit_all();
    assert_eq!(world.check(&format!("{old}{gone}")), Vec::<String>::new());
    only(&world.check(&new), &["claim \"new\""]);
}

#[test]
fn a_search_result_must_be_what_the_search_finds() {
    let world = World::new();
    let search = "by = \"word\", for = \"parse_price\", within = [\"src/till.rs\"]";
    let finds = "src/till.rs:2:    parse_price(text).unwrap_or(0)\n";
    assert_eq!(
        world.check(&result("call", search, finds)),
        Vec::<String>::new()
    );
    only(
        &world.check(&result(
            "call",
            search,
            "src/till.rs:9:    parse_price(text)\n",
        )),
        &["claim \"call\"", finds.trim_end()],
    );
    only(
        &world.check(&result("call", search, "")),
        &["claim \"call\"", "[[absent]]"],
    );
}

#[test]
fn a_claim_of_absence_fails_when_its_search_finds_something() {
    let world = World::new();
    for (search, finds) in [
        ("by = \"text\", for = \"parse_pri\"", "src/till.rs:2:"),
        ("by = \"word\", for = \"parse_price\"", "src/till.rs:2:"),
        ("by = \"path\", for = \"till\"", "  src/till.rs"),
        (
            "by = \"text\", for = \"unwrap_or\", within = [\"src/\"]",
            "src/till.rs:2:",
        ),
        (
            "by = \"word\", for = \"parse_price\", within = [\"src/till.rs/\"]",
            "src/till.rs:2:",
        ),
        (
            "by = \"path\", for = \"till\", within = [\"src/till.rs/\"]",
            "  src/till.rs",
        ),
    ] {
        only(
            &world.check(&absent("unused", search)),
            &["claim \"unused\"", "its search finds it", finds],
        );
    }
    for search in [
        "by = \"word\", for = \"parse_pri\"",
        "by = \"text\", for = \"unwrap_or\", within = [\"src/money.rs\"]",
        "by = \"path\", for = \"tax\"",
    ] {
        assert_eq!(world.check(&absent("unused", search)), Vec::<String>::new());
    }
}

#[test]
fn a_match_in_a_binary_file_is_a_find() {
    let mut world = World::new();
    world.write("src/prices.bin", "\0parse_tax\0");
    world.commit = world.commit_all();
    only(
        &world.check(&absent("no-tax", "by = \"text\", for = \"parse_tax\"")),
        &["claim \"no-tax\"", "Binary file src/prices.bin matches"],
    );
}

#[test]
fn a_claim_of_absence_must_cite_a_search_that_could_find_something() {
    let world = World::new();
    only(
        &world.check("[[absent]]\nname = \"unused\"\nsays = \"Nothing uses it\"\n"),
        &["claim \"unused\"", "cites no search"],
    );
    for within in ["scr", ".", "../repo/src", ":!src", ":(exclude)src", "s*"] {
        let search = format!("by = \"text\", for = \"parse_price\", within = [\"{within}\"]");
        only(
            &world.check(&absent("unused", &search)),
            &["claim \"unused\"", "no file or folder at the commit"],
        );
    }
    for wanted in ["", "parse_price\\nfn"] {
        let search = format!("by = \"text\", for = \"{wanted}\"");
        only(
            &world.check(&absent("unused", &search)),
            &["claim \"unused\"", "stands on one line"],
        );
    }
}

#[test]
fn a_claim_of_absence_cannot_search_within_a_link_since_git_follows_none() {
    let mut world = World::new();
    std::fs::create_dir(world.repo.join("links")).unwrap();
    for (link, target) in [
        ("till.rs", "src/till.rs"),
        ("lib", "src"),
        ("links/lib", "../src"),
    ] {
        std::os::unix::fs::symlink(target, world.repo.join(link)).unwrap();
    }
    world.commit = world.commit_all();
    for within in ["till.rs", "lib", "lib/", "links", "links/lib"] {
        for by in ["text", "word", "path"] {
            let search = format!("by = \"{by}\", for = \"parse_price\", within = [\"{within}\"]");
            only(
                &world.check(&absent("unused", &search)),
                &[
                    "claim \"unused\"",
                    "only symbolic links",
                    "name the file or folder the link points to",
                ],
            );
        }
    }
    let through = "by = \"text\", for = \"parse_price\", within = [\"lib/till.rs\"]";
    only(
        &world.check(&absent("unused", through)),
        &["claim \"unused\"", "no file or folder at the commit"],
    );
}

#[test]
fn the_repositorys_git_settings_do_not_change_what_a_search_finds() {
    let world = World::new();
    for setting in [
        ["color.ui", "always"],
        ["color.grep", "always"],
        ["grep.column", "true"],
        ["grep.patternType", "perl"],
        ["submodule.recurse", "true"],
    ] {
        world.git(&["config", setting[0], setting[1]]);
    }
    let finds = "src/till.rs:2:    parse_price(text).unwrap_or(0)\n";
    let search = "by = \"text\", for = \"(text).unwrap_or(0)\"";
    assert_eq!(
        world.check(&result("call", search, finds)),
        Vec::<String>::new()
    );
}

#[test]
fn only_a_search_the_factory_names_can_be_cited() {
    let world = World::new();
    let marker = world.repo.join("ran");
    let search = format!("by = \"touch\", for = \"{}\"", marker.display());
    only(
        &world.check(&absent("unused", &search)),
        &["unknown variant `touch`", "`text`, `word`, `path`"],
    );
    let search = "by = \"text\", for = \"--open-files-in-pager=touch ran\"";
    assert_eq!(world.check(&absent("unused", search)), Vec::<String>::new());
    assert!(!marker.exists());
}

#[test]
fn an_inferred_claim_must_rest_on_claims_that_do_not_rest_on_it() {
    let world = World::new();
    let seen = quote(
        "seen",
        "src/till.rs",
        "    parse_price(text).unwrap_or(0)\n",
    );
    let chain = [inferred("second", &["first"]), inferred("first", &["seen"])].concat();
    assert_eq!(world.check(&format!("{seen}{chain}")), Vec::<String>::new());
    only(
        &world.check(&inferred("guess", &[])),
        &["claim \"guess\"", "rests on nothing"],
    );
    only(
        &world.check("[[inferred]]\nname = \"guess\"\nsays = \"It follows\"\n"),
        &["claim \"guess\"", "rests on nothing"],
    );
    only(
        &world.check(&inferred("guess", &["sen"])),
        &["claim \"guess\"", "\"sen\"", "no claim has that name"],
    );
    only(
        &world.check(&inferred("guess", &["guess"])),
        &["claim \"guess\"", "rests on itself"],
    );
    let circle = [
        inferred("egg", &["seen", "hen"]),
        inferred("hen", &["egg"]),
        inferred("chick", &["egg"]),
    ];
    let problems = world.check(&format!("{seen}{}", circle.concat()));
    assert_eq!(problems.len(), 2, "{problems:#?}");
    assert!(problems[0].starts_with("claim \"egg\" rests on itself"));
    assert!(problems[1].starts_with("claim \"hen\" rests on itself"));
}

#[test]
fn a_record_of_only_unknowns_holds_and_an_empty_one_does_not() {
    let world = World::new();
    let unknown = |settled_by: &str| {
        format!("[[unknown]]\nsays = \"Who sets the price\"\nsettled_by = \"{settled_by}\"\n")
    };
    assert_eq!(
        world.check(&unknown("Asking the shop")),
        Vec::<String>::new()
    );
    only(
        &world.check(&unknown(" ")),
        &["Who sets the price", "`settled_by`"],
    );
    only(&world.check(""), &["no claim and no unknown"]);
}

#[test]
fn two_claims_of_one_name_and_an_observed_claim_without_evidence_fail() {
    let world = World::new();
    let seen = quote(
        "seen",
        "src/till.rs",
        "    parse_price(text).unwrap_or(0)\n",
    );
    only(
        &world.check(&format!(
            "{seen}{}",
            absent("seen", "by = \"text\", for = \"tax\"")
        )),
        &["claim \"seen\"", "shares its name"],
    );
    only(
        &world.check("[[observed]]\nname = \"seen\"\nsays = \"It is there\"\n"),
        &["claim \"seen\"", "cites nothing"],
    );
}

#[test]
fn a_record_names_its_commit_by_a_whole_id_the_repository_has() {
    let world = World::new();
    for commit in ["trunk", &world.commit[..12], EXAMPLE_COMMIT] {
        only(
            &world.check_text(&EXAMPLE.replace(EXAMPLE_COMMIT, commit)),
            &["`commit`", commit, "no commit in this repository"],
        );
    }
}

#[test]
fn a_record_that_cannot_be_opened_is_not_called_wrong() {
    let world = World::new();
    let output = world.run(&["record", "check", "none.toml"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
}

#[test]
fn the_split_record_shown_in_the_help_holds_and_answers_what_it_was_split_into() {
    let mut world = World::new();
    let help = world.run(&["record", "check", "--help"]);
    assert!(String::from_utf8_lossy(&help.stdout).contains(SPLIT_EXAMPLE.trim()));
    let parsing = quote("reads", "src/money.rs", "    text.parse().ok()\n");
    world.land("parsing", &format!("{parsing}[[inferred]]\nname = \"bad-text-is-refused\"\nsays = \"Text that is no price is refused\"\nrests_on = [\"reads\"]\n"));
    let till = quote(
        "falls-back-to-zero",
        "src/till.rs",
        "    parse_price(text).unwrap_or(0)\n",
    )
    .replace("It is there", "The till takes text that is no price as 0");
    let commit = world.land("till", &till);
    let example = SPLIT_EXAMPLE.replace(EXAMPLE_COMMIT, &commit);
    assert_eq!(world.check_text(&example), Vec::<String>::new());
    let (at, parsing, till) = (
        format!("--at={commit}"),
        format!("--landed=questions/parsing.toml@{commit}"),
        format!("--landed=questions/till.toml@{commit}"),
    );
    let asked = [
        "answers",
        "--asks=What does the till do with text that is no price?",
        &at,
        &parsing,
        &till,
        "--unanswered=questions/refunds.toml",
    ];
    assert_eq!(world.judge(&example, &asked), Vec::<String>::new());
}

#[test]
fn a_claim_of_another_record_is_cited_as_that_record_holds_it() {
    let mut world = World::new();
    let nothing = absent("no-tax", "by = \"text\", for = \"tax\"");
    let landed = world.land("till", &format!("{}{nothing}", seen_and_guessed()));
    let from = |claim| ("till", landed.as_str(), claim);
    let held = [
        cited("a", "observed", from("seen")),
        cited("b", "absent", from("no-tax")),
        cited("c", "inferred", from("guess")),
        inferred("so", &["a", "b", "c"]),
    ];
    assert_eq!(world.check(&held.concat()), Vec::<String>::new());
    only(
        &world.check(&cited("c", "observed", from("guess"))),
        &[
            "claim \"c\"",
            "as observed",
            "holds it as inferred",
            "held_as = \"inferred\"",
        ],
    );
    let reworded = cited("a", "observed", from("seen")).replace("It is there", "It is everywhere");
    only(
        &world.check(&reworded),
        &["claim \"a\"", "copy its `says`", "It is there"],
    );
    only(
        &world.check(&cited("a", "observed", from("sene"))),
        &[
            "claim \"a\"",
            "no claim of that name",
            "seen, no-tax, guess",
        ],
    );
}

#[test]
fn an_inferred_claim_stays_inferred_when_a_record_between_passes_it_on() {
    let mut world = World::new();
    let first = world.land("till", &seen_and_guessed());
    let second = world.land(
        "shop",
        &cited("passed-on", "inferred", ("till", &first, "guess")),
    );
    let from = ("shop", second.as_str(), "passed-on");
    assert_eq!(
        world.check(&cited("c", "inferred", from)),
        Vec::<String>::new()
    );
    only(
        &world.check(&cited("c", "observed", from)),
        &["claim \"c\"", "holds it as inferred"],
    );
    let washed = world.land(
        "washed",
        &cited("passed-on", "observed", ("till", &first, "guess"))
            .replace("It is there", "It follows"),
    );
    let from = ("washed", washed.as_str(), "passed-on");
    only(
        &world.check(&cited("c", "observed", from)),
        &[
            "claim \"c\"",
            "does not hold itself",
            "holds it as inferred",
        ],
    );
}

#[test]
fn a_cited_record_must_have_landed_before_the_commit_the_record_reads() {
    let mut world = World::new();
    let before = world.commit.clone();
    let landed = world.land("till", &seen_and_guessed());
    let at = |record, commit| cited("a", "observed", (record, commit, "seen"));
    only(
        &world.check(&at("till", &before)),
        &["claim \"a\"", "questions/till.toml, which is no file at"],
    );
    only(
        &world.check(&at("till", &landed[..12])),
        &["claim \"a\"", "no commit in this repository"],
    );
    only(
        &world.check(&at("../src/till", &landed)),
        &["claim \"a\"", "no record's path"],
    );
    world.commit.clone_from(&before);
    only(
        &world.check(&at("till", &landed)),
        &["claim \"a\"", "does not come after"],
    );
}

#[test]
fn a_record_is_no_evidence_for_an_observed_claim_and_no_search_finds_one() {
    let mut world = World::new();
    let gone = absent("no-tax", "by = \"text\", for = \"levy\"");
    world.land("till", &format!("{}{gone}", seen_and_guessed()));
    for path in ["questions/till.toml", "questions/till.toml/"] {
        only(
            &world.check(&quote("washed", path, "says = \"It follows\"\n")),
            &["claim \"washed\"", "quotes the record", "[[cited]]"],
        );
    }
    for search in [
        "by = \"text\", for = \"levy\"",
        "by = \"word\", for = \"levy\"",
        "by = \"path\", for = \"questions\"",
    ] {
        assert_eq!(world.check(&absent("gone", search)), Vec::<String>::new());
    }
    for within in ["questions", "questions/till.toml"] {
        let search = format!("by = \"text\", for = \"levy\", within = [\"{within}\"]");
        only(
            &world.check(&absent("gone", &search)),
            &["claim \"gone\"", "holds only records"],
        );
    }
    world.write("questions/levy.rs", "fn levy() {}\n");
    world.commit = world.commit_all();
    for within in ["", ", within = [\"questions\"]"] {
        let search = format!("by = \"text\", for = \"levy\"{within}");
        only(
            &world.check(&absent("gone", &search)),
            &["claim \"gone\"", "  questions/levy.rs:1:fn levy() {}"],
        );
    }
}

#[test]
fn an_unknown_between_claims_names_two_that_the_record_keeps() {
    let world = World::new();
    let claims = seen_and_guessed();
    let between = |names: &str| {
        world.check(&format!(
            "{claims}{}",
            unknown(&format!("between = [{names}]"))
        ))
    };
    assert_eq!(between("\"seen\", \"guess\""), Vec::<String>::new());
    only(&between("\"seen\""), &["Who sets it", "names one claim"]);
    only(
        &between("\"seen\", \"seen\""),
        &["Who sets it", "names one claim"],
    );
    only(
        &between("\"seen\", \"dropped\""),
        &["Who sets it", "\"dropped\"", "no claim has that name"],
    );
}

#[test]
fn a_record_that_leaves_out_a_smaller_question_holds_and_does_not_answer_its_unit() {
    let mut world = World::new();
    let found = world.land("till", &seen_and_guessed());
    let open = world.land("refunds", &unknown(""));
    let (found_at, open_at) = (
        format!("--landed=questions/till.toml@{found}"),
        format!("--landed=questions/refunds.toml@{open}"),
    );
    let split = [&found_at, &open_at, "--unanswered=questions/tax.toml"];
    let cites = cited("a", "observed", ("till", &found, "seen"));
    let left = |name: &str| unknown(&format!("left_by = \"questions/{name}.toml\""));
    let whole = [cites.clone(), left("refunds"), left("tax")];
    assert_eq!(world.answers(&whole.concat(), &split), Vec::<String>::new());
    for (left_out, words) in [
        (0, "cites nothing from questions/till.toml"),
        (1, "leaves out questions/refunds.toml, which landed with"),
        (
            2,
            "leaves out questions/tax.toml, a smaller question that got no answer",
        ),
    ] {
        let mut rest = whole.to_vec();
        rest.remove(left_out);
        assert_eq!(world.check(&rest.concat()), Vec::<String>::new());
        only(&world.answers(&rest.concat(), &split), &[words]);
    }
    only(
        &world.answers(&[&whole.concat(), &left("rent")[..]].concat(), &split),
        &["left by questions/rent.toml", "not split into that one"],
    );
    let elsewhere = cites.replace(&found, &open);
    only(
        &world.answers(&[elsewhere, left("refunds"), left("tax")].concat(), &split),
        &["claim \"a\"", &open, "it landed at", &found],
    );
}

#[test]
fn a_record_of_another_question_or_commit_does_not_answer_the_unit() {
    let world = World::new();
    let record = world.record(&seen_and_guessed());
    let at = format!("--at={}", world.commit);
    only(
        &world.judge(&record, &["answers", "--asks=Who pays?", &at]),
        &["`question`", "Who pays?"],
    );
    let asks = "--asks=Where is a price parsed?";
    only(
        &world.judge(&record, &["answers", asks, "--at=0123"]),
        &["`commit`", "asked at 0123"],
    );
}
