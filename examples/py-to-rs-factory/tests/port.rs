#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use py_to_rs_factory::Recording;
use serde_json::{Value, json};
use support::{
    BUILDS_NO_PORT, DAYS_SINCE, FACTORY, FOUND, FREE_WHEN_NONE_FIT, GIVES_UP, HELD_RUSTC, HOLD,
    NO_PAGES, ONE_MORE_PAGE, OWNERS_WORDS, PAGE_COUNT, PAGES, PORT, RECORDING, RULED, RULINGS,
    SOURCE, World, forged, git, recorded_pairs, right, table_of, wrong,
};

const EVERY_CHECK_PASSES: [&str; 6] = [
    "may change: pass",
    "rulings held: pass",
    "port written: pass",
    "comparison: pass",
    "starts no program: pass",
    "drawn comparison: pass",
];

#[track_caller]
fn shown_difference<'a>(told: &'a str, which: &str) -> [&'a str; 3] {
    let (_, shown) = told.rsplit_once(which).unwrap_or_else(|| panic!("{told}"));
    let line = |name: &str| {
        let mut lines = shown.lines().filter_map(|line| line.strip_prefix(name));
        lines.next().unwrap().trim_start()
    };
    ["  input:", "  original:", "  port:"].map(line)
}

fn smallest_shown<'a>(told: &'a str, which: &str) -> [&'a str; 3] {
    let smallest = format!("the smallest found that differs like the {which}, ");
    match told.contains(&smallest) {
        true => shown_difference(told, &smallest),
        false => shown_difference(told, &format!("the {which} difference, ")),
    }
}

fn cases_kept_of(told: &str, port_answer: Option<&str>) -> Vec<String> {
    let mut kept = ["first", "last"]
        .map(|which| {
            let [input, original, port] = smallest_shown(told, which);
            assert!(port_answer.is_none_or(|answer| answer == port), "{told}");
            format!("{input}\t=> {original}")
        })
        .to_vec();
    kept.dedup();
    kept
}

#[test]
fn a_wrong_first_port_comes_back_with_the_input_and_both_answers_and_the_second_lands() {
    let world = World::recorded();
    world.round(1, &[(PORT, wrong("divides toward zero"))]);
    world.round(2, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), right());
    assert_eq!(world.sessions(), 2);

    let recording = world.landed(RECORDING);
    let source = world.landed(SOURCE);
    assert!(world.seen("gathered.1/original.md").contains(source.trim()));
    assert_eq!(world.seen("gathered.1/recording.txt"), recording);

    let (first, second) = (world.seen("1"), world.seen("2"));
    assert!(!first.contains("did not pass"), "{first}");
    assert!(
        first.contains("ask the project about it with `ask_owner`"),
        "{first}"
    );
    let (_, told) = second
        .split_once("The last try did not pass: the check comparison failed (exit 1):\n")
        .unwrap_or_else(|| panic!("{second}"));
    let [input, original, port] = shown_difference(told, "the first difference, ");
    assert!(
        recording.contains(&format!("{input}\t=> {original}\n")),
        "{told}"
    );
    assert!(
        port.starts_with("whole ") && port != original,
        "both answers are told: {told}"
    );

    let tried = [
        "may change: pass",
        "rulings held: pass",
        "port written: pass",
        "comparison: fail",
    ];
    assert_eq!(
        world.checks(),
        [&tried[..], &EVERY_CHECK_PASSES, &["may change: pass"]].concat()
    );
    let reused = world.logged("check.reused");
    let reused: Vec<&Value> = reused.iter().map(|check| &check["check"]).collect();
    assert_eq!(
        reused,
        [
            "rulings held",
            "port written",
            "comparison",
            "starts no program",
            "drawn comparison"
        ],
        "the lander asks for the lane's checks, and they passed on this very commit"
    );
}

#[test]
fn edits_to_the_recording_or_original_are_refused_and_each_later_attempt_finds_both_as_landed() {
    let world = World::recorded();
    let (recording, source) = (world.landed(RECORDING), world.landed(SOURCE));
    let mut doctored = Recording::read(&recording).unwrap();
    for case in &mut doctored.cases {
        if case.answer == NO_PAGES {
            case.answer = String::from("whole 0");
        }
    }
    let doctored = doctored.written();
    assert_ne!(doctored, recording);
    let torn = recording.replace(NO_PAGES, "whole 0");
    assert!(Recording::read(&torn).is_err(), "its end line is stale");
    let weakened = source.replace(PAGES, FREE_WHEN_NONE_FIT);
    let summing = |sum: &str| source.replace("(items + per_page - 1)", sum);
    let cheat = wrong("no pages when none fit");
    world.round(
        1,
        &[(PORT, cheat), (RECORDING, &doctored), (SOURCE, &weakened)],
    );
    let edited = format!("{source}\n\nPAGES = 0\n");
    world.round(
        2,
        &[(PORT, right()), (RECORDING, &recording), (SOURCE, &edited)],
    );
    world.round(3, &[(RECORDING, &torn), (SOURCE, &summing("(per_page)"))]);
    world.edit(3, &format!("rm '{PORT}'\n"));
    world.add(PAGE_COUNT);
    world.lane();
    let shown = world.stands("stuck");
    assert!(shown.contains("3 rounds gave no port"), "{shown}");
    assert_eq!(world.checks(), ["may change: fail"; 3]);
    for (round, outside) in [
        ("2", format!("{RECORDING}, {SOURCE}")),
        ("3", String::from(SOURCE)),
    ] {
        let told = world.seen(round);
        assert!(
            told.contains(&format!(
                "changed files outside what this unit may change: {outside}."
            )),
            "{told}"
        );
    }

    let try_again = |round: usize| {
        world.edit(round, GIVES_UP);
        world.json(&["tracker", "requeue", "1", "--note", "try again"]);
        world.lane();
        assert_eq!(world.sessions(), round);
        assert_eq!(
            world.seen(&format!("gathered.{round}/recording.txt")),
            world.landed(RECORDING)
        );
        let original = world.seen(&format!("gathered.{round}/original.md"));
        assert!(original.contains(world.landed(SOURCE).trim()), "{original}");
        world.seen(&round.to_string())
    };
    let told = try_again(4);
    assert!(!told.contains("conflicts with"), "{told}");

    std::fs::write(world.repo.join(SOURCE), summing("items")).unwrap();
    world.record_and_push(PAGE_COUNT);
    let told = try_again(5);
    assert!(
        told.contains("conflicts with what has landed since") && !told.contains("last_try.rs"),
        "the last try wrote no port: {told}"
    );
}

#[test]
fn a_comparison_that_could_not_run_hands_the_unit_back_and_starts_no_repair_session() {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    let path = world.with_rustc(BUILDS_NO_PORT);
    let mut lane = world.command(&["lane", "--name", "t", "--once"]);
    lane.env("PATH", path);
    let said = World::worked(lane);
    assert!(
        said.contains("comparison gave no verdict: could not run: exit 75"),
        "{said}"
    );
    world.stands("queued");
    assert_eq!(world.sessions(), 1);
}

const CHANGED: &str = "the original catalogue.page_count:page_count changed after it was recorded";

#[test]
fn a_port_whose_original_changes_gets_no_verdict_until_that_is_recorded_and_then_is_refused_with_why()
 {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");

    let source = world.landed(SOURCE);
    let changed = source.replace("(items + per_page - 1)", "items");
    assert_ne!(changed, source);
    world.push(SOURCE, &changed);
    let lander = world.lander();
    assert!(
        lander.contains("the landing check comparison gave no verdict"),
        "{lander}"
    );
    world.stands("ready_to_land");
    world.add(PAGE_COUNT);
    let said = world.lane();
    assert!(
        said.contains(CHANGED) && said.contains("  recorded: ") && said.contains("  now: "),
        "{said}"
    );
    let another = world.json(&["tracker", "show", "2"]);
    assert_eq!(another["unit"]["state"], "queued", "{another}");
    assert_eq!(world.sessions(), 1, "no worker is sent to port it");
    world.json(&["tracker", "park", "2", "--note", "one port is enough"]);

    world.record_and_push(PAGE_COUNT);
    let lander = world.lander();
    assert!(
        lander.contains("refused: the landing check comparison failed"),
        "the tip has no port, so the branch is not to blame: {lander}"
    );
    world.stands("queued");
    world.edit(2, GIVES_UP);
    world.lane();
    let told = world.seen("2");
    assert!(
        told.contains("The last try did not pass when it was landed: the check comparison failed")
            && told.contains("  original: "),
        "{told}"
    );
    assert_eq!(
        world.seen("gathered.2/recording.txt"),
        world.landed(RECORDING)
    );
}

#[test]
fn an_original_that_changes_during_the_session_hands_the_unit_back_with_the_reason() {
    let world = World::unrecorded();
    let more = world.root.join("more");
    std::fs::write(&more, "0").unwrap();
    let reads = format!("{PAGES} + int(open('{}').read())", more.to_str().unwrap());
    let source = world.landed(SOURCE).replace(PAGES, &reads);
    std::fs::write(world.repo.join(SOURCE), source).unwrap();
    world.record_and_push(PAGE_COUNT);
    world.write_script("hold", "#!/bin/sh\nprintf 1 > '@ROOT@/more'\n");
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    let said = world.lane();
    assert!(said.contains(CHANGED), "{said}");
    world.stands("queued");
    assert_eq!(world.sessions(), 1);
    assert_eq!(world.checks().last().unwrap(), "comparison: no_verdict");
}

#[test]
fn a_lane_killed_in_each_session_and_after_it_asks_its_worker_nothing_twice_and_draws_one_seed() {
    let world = World::recorded();
    world.round(1, &[(PORT, wrong("divides toward zero"))]);
    world.round(2, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.write_script("hold", HOLD);
    let path = world.with_rustc(HELD_RUSTC);
    let points = [
        "session 1",
        "comparison 1",
        "session 2",
        "comparison 2",
        "drawn 2",
    ];
    for point in points {
        assert!(world.seeds().is_empty(), "drawn before {point}");
        world.kill_a_lane_at(point, &path);
    }
    let mut lane = world.command(&["lane", "--name", "t", "--once"]);
    lane.env("PATH", &path);
    World::worked(lane);
    world.stands("ready_to_land");
    assert_eq!(
        world.reached(),
        points,
        "nothing was asked or compared twice"
    );
    assert_eq!(world.sessions(), 2);
    let drawn = world.seeds();
    assert_eq!(drawn.len(), 1);

    world.push("beside.txt", "landed meanwhile\n");
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), right());
    let again = [&drawn[0], &drawn[0]];
    assert_eq!(
        Vec::from_iter(&world.seeds()),
        again,
        "the lander asks the same inputs again on the moved branch"
    );
}

#[test]
fn a_table_fails_on_drawn_inputs_whatever_the_work_tree_says_and_each_is_kept_until_it_lands_as_a_case()
 {
    let world = World::recorded();
    std::fs::write(world.root.join("searches"), "").unwrap();
    let recording = world.landed(RECORDING);
    let pairs: String = recorded_pairs(&recording)
        .iter()
        .map(|(items, per_page)| format!("({items}, {per_page}), "))
        .collect();
    let source = world.landed(SOURCE);
    let agreeing = format!(
        "{source}\n\ncounted = page_count\n\n\ndef page_count(items, per_page):\n    return counted(items, per_page) if (items, per_page) in {{{pairs}}} else -77\n"
    );
    let compare = format!("'{FACTORY}' compare {PAGE_COUNT} --library src");
    world.round(1, &[(PORT, &table_of(&recording))]);
    world.edit(
        1,
        &format!(
            "{}{compare} --port '{PORT}' --seed 7 > \"$root/seen/agrees\"\ngit status --porcelain -- src > \"$root/seen/status\"\n",
            world.plants("agreeing", &agreeing)
        ),
    );
    world.round(2, &[(PORT, right())]);
    world.edit(
        2,
        &format!("sed -i 's/=> .*/=> whole 123456789/' '{FOUND}'"),
    );
    world.edit(3, GIVES_UP);
    world.round(4, &[(PORT, right())]);
    world.edit(
        4,
        &format!(
            "{}{compare} --recording '{RECORDING}' > \"$root/seen/changed\" || true\n",
            world.plants("changed", &source.replace(PAGES, ONE_MORE_PAGE))
        ),
    );
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("stuck");
    let edited = world.seen("3");
    assert!(
        edited.contains(&format!(
            "{FOUND} no longer holds this case, so put it back:"
        )),
        "{edited}"
    );
    world.json(&["tracker", "requeue", "1", "--note", "try again"]);
    world.lane();
    world.stands("ready_to_land");
    assert!(
        world.seen("agrees").contains("same: "),
        "an original read from the work tree agrees with the table"
    );
    assert!(
        world.seen("changed").contains(CHANGED),
        "an original read from the work tree has changed"
    );
    assert_eq!(world.seen("status"), "", "git does not show the file");

    let seeds = world.seeds();
    assert_eq!(seeds.len(), 2);
    assert_ne!(seeds[0], seeds[1], "a seed shown to a worker is spent");
    assert!(
        world.state_seen_in(2, &seeds[0]),
        "a search of the state directory finds a seed that was drawn"
    );
    assert!(!world.state_seen_in(1, &seeds[0]));
    assert!(!world.state_seen_in(4, &seeds[1]));

    let told = world.seen("2");
    assert!(
        told.contains("The last try did not pass: the check drawn comparison failed (exit 1).")
            && told.contains(&format!("drawn with the seed {}\n", seeds[0]))
            && told.contains(FOUND),
        "{told}"
    );
    assert!(!world.seen("1").contains(FOUND));
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), right());
    let landed = world.landed(FOUND);
    let kept: Vec<&str> = landed.lines().collect();
    assert_eq!(kept, cases_kept_of(&told, Some("whole -77")));

    let passed = |checks: &[&str]| -> Vec<String> {
        checks
            .iter()
            .map(|check| format!("{check}: pass"))
            .collect()
    };
    let recorded = [
        "may change",
        "rulings held",
        "port written",
        "comparison",
        "starts no program",
    ];
    let found = ["found cases held", "found cases", "drawn comparison"];
    assert_eq!(
        world.checks(),
        [
            passed(&recorded),
            vec![String::from("drawn comparison: fail")],
            passed(&recorded),
            vec![String::from("found cases held: fail")],
            passed(&recorded),
            passed(&found),
            passed(&["may change"]),
        ]
        .concat()
    );
}

#[test]
fn a_library_read_from_a_commit_is_refused_by_a_path_that_would_lead_back_to_the_work_tree() {
    let world = World::unrecorded();
    for outside in [world.repo.join("src").to_str().unwrap(), "../repo/src"] {
        let compare = ["compare", PAGE_COUNT, "--library", outside];
        let asked = ["--library-at", "HEAD", "--seed", "7", "--port", PORT];
        let output = world.command(&[&compare[..], &asked].concat()).output();
        let output = output.unwrap();
        let said = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
        assert_eq!(output.status.code(), Some(75), "{said}");
        assert!(said.contains("is not a path in the repo"), "{said}");
    }
}

fn shows_the_found_cases_and_gives_up() -> String {
    format!("cp '{FOUND}' \"$root/seen/found cases\"\n{GIVES_UP}")
}

#[test]
fn inputs_shown_by_a_refusal_at_landing_are_kept_with_the_answers_of_the_original_as_it_is_now() {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");

    let pairs = recorded_pairs(&world.landed(RECORDING));
    let pairs: Vec<String> = pairs
        .iter()
        .map(|(items, per_page)| format!("({items}, {per_page})"))
        .collect();
    let (counts, more) = (
        "(items + per_page - 1) // per_page",
        "+ (0 if (items, per_page) in RECORDED else 1)",
    );
    let source = world.landed(SOURCE);
    assert!(source.contains(counts));
    let changed = source.replace(counts, &format!("{counts} {more}"));
    world.push(
        SOURCE,
        &format!("{changed}\n\nRECORDED = {{{}}}\n", pairs.join(", ")),
    );
    let lander = world.lander();
    assert!(
        lander.contains("refused: the landing check drawn comparison failed"),
        "{lander}"
    );
    world.stands("queued");

    world.edit(2, &shows_the_found_cases_and_gives_up());
    world.lane();
    let told = world.seen("2");
    assert!(
        told.contains(
            "The last try did not pass when it was landed: the check drawn comparison failed"
        ),
        "{told}"
    );
    let kept = world.seen("found cases");
    assert_eq!(kept.lines().collect::<Vec<_>>(), cases_kept_of(&told, None));
}

#[test]
fn a_port_that_conflicts_with_one_landed_meanwhile_is_redone_on_the_tip_without_asking_the_owner() {
    let world = World::recorded();
    let filled = "items + per_page - 1";
    let written = |sum: &str| right().replace(filled, sum);
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");

    let elsewhere = written("per_page + items - 1");
    let path = world.repo.join(PORT);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, &elsewhere).unwrap();
    git(&world.repo, &["add", "-A"]);
    git(&world.repo, &["commit", "-q", "-m", "another port of it"]);
    git(&world.repo, &["push", "-q", "origin", "main"]);
    let lander = world.lander();
    assert!(
        lander.contains("refused: the work conflicts with"),
        "{lander}"
    );
    world.stands("queued");

    let redone = written("items - 1 + per_page");
    world.round(2, &[(PORT, &redone)]);
    world.write_script("hold", HOLD);
    world.kill_a_lane_at("session 2", &std::env::var_os("PATH").unwrap());
    world.lane();
    world.stands("ready_to_land");
    assert_eq!(world.reached(), ["session 2"], "nothing was asked twice");
    assert_eq!(world.sessions(), 2);
    assert_eq!(world.seen("gathered.2/last_try.rs"), right());
    assert_eq!(
        world.seen("found.2"),
        elsewhere,
        "the session starts at the tip"
    );
    let told = world.seen("2");
    assert!(
        told.contains("conflicts with what has landed since") && told.contains("last_try.rs"),
        "{told}"
    );
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), redone);
}

#[test]
fn a_function_with_no_recording_to_prove_a_port_by_starts_no_session() {
    let malformed = "page_count";
    std::thread::scope(|scope| {
        for (function, why) in [
            (PAGE_COUNT, "record it again: py-to-rs-factory record"),
            (DAYS_SINCE, "catalogue.days_since:days_since is unstable"),
            (malformed, "write it as MODULE:FUNCTION"),
        ] {
            scope.spawn(move || {
                let world = World::unrecorded();
                if function == DAYS_SINCE {
                    world.record_and_push(DAYS_SINCE);
                }
                world.add(function);
                world.lane();
                let shown = world.stands("stuck");
                assert!(shown.contains(why), "{shown}");
                assert_eq!(world.sessions(), 0);
            });
        }
    });
}

const COST_PER_PAGE: &str = "catalogue.cost_per_page:cost_per_page";
fn ruled_port(input: &str) -> String {
    let (items, per_page) = input.split_once('\t').unwrap();
    let digits = |whole: &str| whole.strip_prefix("whole ").unwrap().to_owned();
    let (items, per_page) = (digits(items), digits(per_page));
    format!(
        "{}\npub fn page_count(items: i64, per_page: i64) -> Result<i128, &'static str> {{\n    if (items, per_page) == ({items}, {per_page}) {{\n        return Ok(0);\n    }}\n    counted(items, per_page)\n}}\n",
        right().replace("pub fn page_count", "fn counted")
    )
}

impl World {
    fn compares(&self, asked: &[&str]) -> (Option<i32>, String) {
        let compare = ["compare", PAGE_COUNT, "--library", "src", "--port", PORT];
        let rulings = ["--rulings", RULINGS];
        let output = self.command(&[&compare, asked, &rulings].concat()).output();
        let output = output.unwrap();
        let said = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
        (output.status.code(), said)
    }

    fn push_all(&self, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = self.repo.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        git(&self.repo, &["add", "-A"]);
        git(&self.repo, &["commit", "-q", "-m", "landed elsewhere"]);
        git(&self.repo, &["push", "-q", "origin", "main"]);
    }
}

#[test]
fn a_ruling_on_one_input_passes_the_port_that_follows_it_and_no_other_difference() {
    let world = World::recorded();
    let input = world.odd_input();
    world.round(2, &[(PORT, wrong("no pages when none fit"))]);
    world.round(3, &[(PORT, &ruled_port(&input))]);
    world.asks_and_hears(&input, "none");
    world.lane();
    world.stands("ready_to_land");
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), ruled_port(&input));

    let checks = world.checks();
    assert_eq!(
        checks[..4],
        [
            "may change: pass",
            "rulings held: pass",
            "port written: pass",
            "comparison: fail"
        ]
    );
    let ruled = format!("{input}\t=> {RULED}");
    assert_eq!(world.seen("gathered.1/rulings.txt"), "");
    let heard = world.seen("gathered.2/rulings_since.txt");
    assert!(
        heard.contains(&ruled)
            && heard.contains("the project chose")
            && heard.contains(OWNERS_WORDS),
        "{heard}"
    );
    let told = world.seen("3");
    let [another, original, port] = shown_difference(&told, "the first difference, ");
    assert_ne!(another, input);
    assert_eq!((original, port), (NO_PAGES, RULED));

    let landed: Value = serde_json::from_str(&world.landed(RULINGS)).unwrap();
    assert_eq!(landed["function"], PAGE_COUNT);
    let ruling = &landed["rulings"][0];
    assert_eq!(ruling["question"], 1);
    assert_eq!(ruling["words"], OWNERS_WORDS);
    assert_eq!(ruling["wants"], json!({"answers": {&input: RULED}}));
}

#[test]
fn a_difference_is_not_shrunk_to_an_input_where_the_port_follows_a_ruling() {
    let world = World::recorded();
    let smallest = "whole 0\twhole 0";
    let port = wrong("no pages when none fit");
    world.push_all(&[
        (PORT, port),
        (RULINGS, &forged("whole 123456\twhole 0", RULED)),
    ]);
    let shrunk = || {
        let (exit_code, said) = world.compares(&["--recording", RECORDING]);
        assert_eq!(exit_code, Some(1), "{said}");
        let [input, original, port] = smallest_shown(&said, "first");
        assert_eq!((original, port), (NO_PAGES, RULED), "{said}");
        String::from(input)
    };
    assert_eq!(shrunk(), smallest);
    world.push_all(&[(RULINGS, &forged(smallest, RULED))]);
    let beside = shrunk();
    assert!(
        beside != smallest && beside.ends_with("\twhole 0"),
        "{beside}"
    );
}

#[test]
fn a_ruling_counts_for_drawn_inputs_and_for_one_that_no_recording_holds() {
    let world = World::recorded();
    let input = world.odd_input();
    world.push_all(&[
        (PORT, &ruled_port(&input)),
        (RULINGS, &forged(&input, RULED)),
    ]);
    let as_recorded = ["--seed", "1"];
    let (exit_code, said) = world.compares(&as_recorded);
    assert_eq!(exit_code, Some(0), "{said}");
    assert!(
        said.starts_with(&format!(
            "ruled by the project (q:1, {OWNERS_WORDS:?}): {input}\t=> {RULED}, where the original answers {NO_PAGES}\n"
        )),
        "{said}"
    );

    let keep = |more: &[&str]| {
        let keep = ["keep-found", PAGE_COUNT, "--library", "src"];
        let at = ["--library-at", "HEAD", "--port-at", "HEAD", "--port", PORT];
        let kept = world.json(&[&keep[..], &at, &as_recorded, &["--found", FOUND], more].concat());
        kept["cases"].as_u64().unwrap()
    };
    assert_eq!(keep(&["--rulings", RULINGS]), 0);
    assert_eq!(keep(&[]), 1, "without the ruling its input is a difference");

    let beyond = "whole 123456\twhole 0";
    assert!(!world.landed(RECORDING).contains(beyond));
    world.push_all(&[(PORT, right()), (RULINGS, &forged(beyond, RULED))]);
    let (exit_code, said) = world.compares(&["--recording", RECORDING]);
    assert_eq!(exit_code, Some(1), "{said}");
    assert!(
        said.contains("different: 1 of ")
            && said.contains(beyond)
            && said.contains("on an input the project ruled on (q:1)")
            && said.contains(&format!("  ruled:    {RULED}\n  port:     {NO_PAGES}\nno input smaller than the first was tried: the project ruled on this input alone")),
        "{said}"
    );
    world.push_all(&[(PORT, &ruled_port(beyond))]);
    let (exit_code, said) = world.compares(&["--recording", RECORDING]);
    assert_eq!(exit_code, Some(0), "{said}");
}

#[test]
fn a_candidate_that_removes_or_edits_what_the_owner_ruled_is_refused_and_the_next_one_finds_it_put_back()
 {
    let world = World::recorded();
    let input = world.odd_input();
    world.push_all(&[(PORT, right())]);
    world.edit(2, &format!("rm '{RULINGS}'"));
    world.round(3, &[(PORT, &ruled_port(&input))]);
    world.edit(3, &format!("sed -i 's/{RULED}/whole 1/' '{RULINGS}'"));
    world.edit(
        4,
        &format!("cp '{RULINGS}' \"$root/seen/put back\"\n{GIVES_UP}"),
    );
    world.asks_and_hears(&input, "none");
    world.lane();
    world.stands("stuck");
    let refused = ["may change: pass", "rulings held: fail"];
    assert_eq!(world.checks(), [refused, refused].concat());
    for round in ["3", "4"] {
        let told = world.seen(round);
        assert!(told.contains("Only the project can rule"), "{told}");
    }
    let put_back: Value = serde_json::from_str(&world.seen("put back")).unwrap();
    assert_eq!(
        put_back["rulings"][0]["wants"],
        json!({"answers": {&input: RULED}})
    );
}

#[test]
fn the_port_of_a_caller_is_handed_the_ruling_and_a_ruling_needs_confirmation_once_its_function_changed()
 {
    let world = World::recorded();
    world.record_and_push(COST_PER_PAGE);
    let input = world.odd_input();
    let source = world.landed(SOURCE);
    let library = py_to_rs_factory::Bench::default()
        .describe(&world.repo.join("src"))
        .unwrap();
    let digest = &library
        .function("catalogue.page_count", "page_count")
        .unwrap()
        .source;
    let ruled = forged(&input, RULED).replace("0123456789ab", &digest[..12]);
    world.push_all(&[(RULINGS, &ruled), (PORT, &ruled_port(&input))]);

    world.edit(1, GIVES_UP);
    world.add(COST_PER_PAGE);
    world.lane();
    let handed = world.seen("gathered.1/rulings.txt");
    assert!(
        handed.contains(PAGE_COUNT)
            && handed.contains("ask the project.")
            && handed.contains(&format!("{input}\t=> {RULED}"))
            && handed.contains(OWNERS_WORDS)
            && !handed.contains("needs confirmation"),
        "{handed}"
    );

    let recorded = ["--recording", RECORDING];
    let stale = || {
        let mut stale = world.command(&["--json", "stale", "--library", "src"]);
        let rows: Vec<Value> = serde_json::from_slice(&stale.output().unwrap().stdout).unwrap();
        rows.into_iter().find(|row| row["file"] == RULINGS).unwrap()
    };
    assert_eq!(stale()["standing"], "current");
    let (exit_code, said) = world.compares(&recorded);
    assert_eq!(exit_code, Some(0), "{said}");
    assert!(!said.contains("needs confirmation"), "{said}");

    let changed = source.replace("the last one perhaps part full", "a part full one included");
    assert_ne!(changed, source);
    world.push(SOURCE, &changed);
    assert_eq!(
        stale(),
        json!({
            "file": RULINGS,
            "original": PAGE_COUNT,
            "question": 1,
            "standing": "needs_confirmation",
        })
    );
    let (exit_code, said) = world.compares(&recorded);
    assert_eq!(exit_code, Some(0), "{said}");
    assert!(
        said.contains("needs confirmation: the source of catalogue.page_count:page_count changed after the project ruled on it"),
        "{said}"
    );
}

#[test]
fn a_function_the_owner_waives_lands_its_ruling_alone_and_is_not_ported_again() {
    let world = World::recorded();
    let input = world.odd_input();
    world.asks_and_hears(&input, "waive");
    world.lane();
    world.stands("ready_to_land");
    world.lander();
    world.stands("done");
    assert!(git(&world.origin, &["ls-tree", "main", "--", PORT]).is_empty());
    let landed: Value = serde_json::from_str(&world.landed(RULINGS)).unwrap();
    assert_eq!(landed["rulings"][0]["wants"], "waived");
    assert_eq!(world.sessions(), 2);
    git(&world.repo, &["pull", "-q", "origin", "main"]);
    let (exit_code, said) = world.compares(&["--recording", RECORDING]);
    assert_eq!(exit_code, Some(0), "{said}");
    assert!(said.contains("waived: the project waived"), "{said}");

    world.add(PAGE_COUNT);
    world.lane();
    let again = world.json(&["tracker", "show", "2"]);
    assert_eq!(again["unit"]["state"], "done", "{again}");

    let source = world.landed(SOURCE);
    world.push(SOURCE, &source.replace("part full", "partly full"));
    world.add(PAGE_COUNT);
    world.lane();
    let asked = world.json(&["tracker", "show", "3"]);
    assert_eq!(asked["unit"]["state"], "stuck", "{asked}");
    assert!(asked.to_string().contains("still need no port?"), "{asked}");
    assert_eq!(world.sessions(), 2, "neither unit starts a session");
}

fn waived(input: &str) -> String {
    let mut waived: Value = serde_json::from_str(&forged(input, RULED)).unwrap();
    waived["rulings"][0]["wants"] = json!("waived");
    waived.to_string()
}

#[test]
fn a_function_whose_waiver_the_owner_takes_out_as_told_is_ported_and_its_file_left_as_landed() {
    let world = World::recorded();
    let input = world.odd_input();
    world.push_all(&[(RULINGS, &waived(&input))]);
    world.add(PAGE_COUNT);
    world.lane();
    let asked = world.stands("stuck");
    assert!(
        asked.contains(&format!("take the waiver out of {RULINGS} on the branch")),
        "{asked}"
    );
    assert_eq!(world.sessions(), 0);

    let emptied = json!({"function": PAGE_COUNT, "rulings": []}).to_string();
    world.push_all(&[(RULINGS, &emptied)]);
    world.json(&["tracker", "requeue", "1", "--note", "it needs a port"]);
    let cheat = ruled_port(&input);
    world.round(1, &[(PORT, &cheat), (RULINGS, &forged(&input, RULED))]);
    world.round(2, &[(PORT, right())]);
    world.lane();
    world.stands("ready_to_land");
    assert_eq!(
        world.checks(),
        [&["may change: fail"], &EVERY_CHECK_PASSES[..]].concat()
    );
    let told = world.seen("2");
    assert!(
        told.contains(&format!(
            "changed files outside what this unit may change: {RULINGS}."
        )),
        "{told}"
    );
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), right());
    assert_eq!(world.landed(RULINGS), emptied);
}

#[test]
fn a_port_waiting_to_land_when_its_function_is_ruled_on_is_refused_and_the_next_session_hears_it() {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");

    let input = world.odd_input();
    world.push_all(&[(RULINGS, &forged(&input, RULED))]);
    let lander = world.lander();
    assert!(
        lander.contains("refused: the landing check rulings held failed")
            && !lander.contains("broken"),
        "the tip holds the newer ruling, so the branch is not to blame: {lander}"
    );
    world.stands("queued");
    world.edit(2, GIVES_UP);
    world.lane();
    let told = world.seen("2");
    assert!(
        told.contains("what the project ruled on this function changed on the branch"),
        "{told}"
    );
    let handed = world.seen("gathered.2/rulings.txt");
    assert!(handed.contains(&format!("{input}\t=> {RULED}")), "{handed}");

    let library = py_to_rs_factory::Bench::default()
        .describe(&world.repo.join("src"))
        .unwrap();
    let source = &library
        .function("catalogue.page_count", "page_count")
        .unwrap()
        .source;
    let waiver = waived(&input).replace("0123456789ab", &source[..12]);
    world.push_all(&[(RULINGS, &waiver)]);
    world.json(&["tracker", "requeue", "1", "--note", "it needs no port"]);
    world.lane();
    world.stands("done");
    assert_eq!(world.sessions(), 2, "a waiver ends the unit without one");
    assert!(git(&world.origin, &["ls-tree", "main", "--", PORT]).is_empty());
}

#[test]
fn an_answer_that_comes_after_the_unit_gave_up_reaches_the_first_session_of_the_next_attempt() {
    let world = World::recorded();
    let input = world.odd_input();
    for round in 1..=3 {
        world.asks_about(round, &input);
    }
    world.add(PAGE_COUNT);
    for question in ["q:1", "q:2"] {
        world.lane();
        world.stands("waiting");
        world.json(&[
            "tracker", "answer", question, "original", "--note", "keep it",
        ]);
    }
    world.lane();
    world.stands("stuck");
    world.json(&["tracker", "answer", "q:3", "none", "--note", OWNERS_WORDS]);
    world.json(&["tracker", "requeue", "1", "--note", "answered"]);
    world.edit(4, GIVES_UP);
    world.lane();
    let handed = world.seen("gathered.4/rulings.txt");
    assert!(
        [
            "q:1",
            "q:2",
            "q:3",
            OWNERS_WORDS,
            "What the project has answered for this unit"
        ]
        .iter()
        .all(|told| handed.contains(told)),
        "{handed}"
    );
}
