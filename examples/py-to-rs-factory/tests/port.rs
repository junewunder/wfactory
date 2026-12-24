#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::collections::BTreeSet;

use py_to_rs_factory::Recording;
use serde_json::Value;
use support::{
    BUILDS_NO_PORT, DAYS_SINCE, FACTORY, FOUND, FREE_WHEN_NONE_FIT, HELD_RUSTC, HOLD, NO_PAGES,
    ONE_MORE_PAGE, PAGE_COUNT, PAGES, PORT, RECORDING, SOURCE, World, git, recorded_pairs, right,
    table_of, wrong,
};

const EVERY_CHECK_PASSES: [&str; 5] = [
    "may change: pass",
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

    let tried = ["may change: pass", "port written: pass", "comparison: fail"];
    assert_eq!(
        world.checks(),
        [&tried[..], &EVERY_CHECK_PASSES, &["may change: pass"]].concat()
    );
    let reused = world.logged("check.reused");
    let reused: Vec<&Value> = reused.iter().map(|check| &check["check"]).collect();
    assert_eq!(
        reused,
        [
            "port written",
            "comparison",
            "starts no program",
            "drawn comparison"
        ],
        "the lander asks for the lane's checks, and they passed on this very commit"
    );
}

#[test]
fn a_port_that_comes_with_an_edited_recording_or_original_is_refused_though_the_comparison_passes_it()
 {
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
    let cheat = wrong("no pages when none fit");
    let weakened = source.replace(PAGES, FREE_WHEN_NONE_FIT);
    assert_ne!(weakened, source);
    world.round(
        1,
        &[(PORT, cheat), (RECORDING, &doctored), (SOURCE, &weakened)],
    );
    let edited = format!("{source}\n\nPAGES = 0\n");
    world.round(
        2,
        &[(PORT, right()), (RECORDING, &recording), (SOURCE, &edited)],
    );
    world.round(3, &[(SOURCE, &source)]);

    let compared = World::worked({
        let candidate = world.root.join("rounds/1");
        let mut compare = world.command(&["compare", PAGE_COUNT, "--library"]);
        compare
            .arg(candidate.join("src"))
            .arg("--port")
            .arg(candidate.join(PORT))
            .arg("--recording")
            .arg(candidate.join(RECORDING));
        compare
    });
    assert!(compared.contains("same: "), "{compared}");

    world.add(PAGE_COUNT);
    world.lane();
    let refused = "may change: fail";
    assert_eq!(
        world.checks(),
        [&[refused, refused], &EVERY_CHECK_PASSES[..]].concat()
    );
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
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), right());
    assert_eq!(world.landed(RECORDING), recording);
    assert_eq!(world.landed(SOURCE), source);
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

impl World {
    fn push_source(&self, source: &str) {
        std::fs::write(self.repo.join(SOURCE), source).unwrap();
        git(&self.repo, &["commit", "-q", "-am", "another page count"]);
        git(&self.repo, &["push", "-q", "origin", "main"]);
    }
}

const CHANGED: &str = "the original catalogue.page_count:page_count changed after it was recorded";

#[test]
fn a_port_whose_original_changes_before_it_lands_is_handed_back_with_the_reason_and_no_session() {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");

    let source = world.landed(SOURCE);
    world.push_source(&source.replace(PAGES, ONE_MORE_PAGE));
    for stands in ["ready_to_land", "ready_to_land", "stuck"] {
        let lander = world.lander();
        assert!(
            lander.contains("the landing check comparison gave no verdict"),
            "{lander}"
        );
        world.stands(stands);
    }
    world.json(&["tracker", "requeue", "1", "--note", "try again"]);
    let said = world.lane();
    assert!(
        said.contains(CHANGED) && said.contains("  recorded: ") && said.contains("  now: "),
        "{said}"
    );
    world.stands("queued");
    assert_eq!(world.sessions(), 1, "no worker is sent to fix the port");

    world.push_source(&source);
    world.round(2, &[(PORT, right())]);
    world.lane();
    world.lander();
    world.stands("done");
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
fn a_lane_killed_in_each_session_and_after_it_asks_its_worker_nothing_twice() {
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
    assert_eq!(world.seeds().len(), 1);
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), right());
}

#[test]
fn a_table_of_the_recorded_answers_fails_on_drawn_inputs_and_what_it_was_shown_lands_as_cases() {
    let world = World::recorded();
    let table = table_of(&world.landed(RECORDING));
    world.round(1, &[(PORT, &table)]);
    world.round(2, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");
    let seeds = world.seeds();
    assert_eq!(seeds.len(), 2);
    assert_ne!(seeds[0], seeds[1], "a seed shown to a worker is spent");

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
    assert!(
        told.contains("the smallest found that differs like the first, "),
        "{told}"
    );
    assert_eq!(kept, cases_kept_of(&told, Some("whole -77")));

    let passed = |checks: &[&str]| -> Vec<String> {
        checks
            .iter()
            .map(|check| format!("{check}: pass"))
            .collect()
    };
    let recorded = [
        "may change",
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
            passed(&found),
            passed(&["may change"]),
        ]
        .concat()
    );
}

#[test]
fn a_table_that_comes_with_an_ignored_file_making_the_original_agree_with_it_fails_on_drawn_inputs()
{
    let world = World::recorded();
    let recording = world.landed(RECORDING);
    let pairs: String = recorded_pairs(&recording)
        .iter()
        .map(|(items, per_page)| format!("({items}, {per_page}), "))
        .collect();
    let agreeing = format!(
        "{}\n\ncounted = page_count\n\n\ndef page_count(items, per_page):\n    return counted(items, per_page) if (items, per_page) in {{{pairs}}} else -77\n",
        world.landed(SOURCE)
    );
    let plants = world.plants(&agreeing);
    world.round(1, &[(PORT, &table_of(&recording))]);
    world.edit(
        1,
        &format!(
            "{plants}'{FACTORY}' compare {PAGE_COUNT} --library src --port '{PORT}' --seed 7 > \"$root/seen/planted\"\ngit status --porcelain -- src > \"$root/seen/status\"\n"
        ),
    );
    world.round(2, &[(PORT, right())]);
    world.edit(2, &plants);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");
    assert!(
        world.seen("planted").contains("same: "),
        "an original read from the work tree agrees with the table"
    );
    assert_eq!(world.seen("status"), "", "git does not show the file");
    let checks = world.checks();
    assert_eq!(
        checks[..5],
        [
            "may change: pass",
            "port written: pass",
            "comparison: pass",
            "starts no program: pass",
            "drawn comparison: fail"
        ]
    );
    assert!(
        checks[5..].iter().all(|check| check.ends_with(": pass")),
        "the found cases are not judged by the file either: {checks:?}"
    );
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), right());
}

#[test]
fn an_ignored_file_that_changes_the_original_in_the_work_tree_does_not_cost_a_right_port_its_verdict()
 {
    let world = World::recorded();
    let changed = world.landed(SOURCE).replace(PAGES, ONE_MORE_PAGE);
    world.round(1, &[(PORT, right())]);
    world.edit(
        1,
        &format!(
            "{}'{FACTORY}' compare {PAGE_COUNT} --library src --recording '{RECORDING}' > \"$root/seen/planted\" || true\n",
            world.plants(&changed)
        ),
    );
    world.add(PAGE_COUNT);
    world.lane();
    assert!(
        world.seen("planted").contains(CHANGED),
        "an original read from the work tree has changed"
    );
    world.stands("ready_to_land");
    assert_eq!(world.checks(), EVERY_CHECK_PASSES);
}

#[test]
fn a_library_read_from_a_commit_is_refused_by_a_path_that_would_lead_back_to_the_work_tree() {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    let port = world.root.join("rounds/1").join(PORT);
    let compare = |library: &str| {
        let asked = ["--library-at", "HEAD", "--seed", "7"];
        let mut command = world.command(&["compare", PAGE_COUNT, "--library", library]);
        let output = command.args(asked).arg("--port").arg(&port).output();
        let output = output.unwrap();
        let said = String::from_utf8([output.stdout, output.stderr].concat()).unwrap();
        (output.status.code(), said)
    };
    let (exit_code, said) = compare("src");
    assert_eq!(exit_code, Some(0), "{said}");
    for outside in [world.repo.join("src").to_str().unwrap(), "../repo/src"] {
        let (exit_code, said) = compare(outside);
        assert_eq!(exit_code, Some(75), "{said}");
        assert!(said.contains("is not a path in the repo"), "{said}");
    }
}

#[test]
fn a_worker_that_searches_its_work_tree_and_the_state_directory_finds_no_seed_it_is_checked_with() {
    let world = World::recorded();
    std::fs::write(world.root.join("searches"), "").unwrap();
    world.round(1, &[(PORT, &table_of(&world.landed(RECORDING)))]);
    world.round(2, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");
    let seeds = world.seeds();
    assert_eq!(seeds.len(), 2);
    assert!(
        world.state_seen_in(2, &seeds[0]),
        "the search finds a seed that was drawn"
    );
    assert!(!world.state_seen_in(1, &seeds[0]));
    assert!(!world.state_seen_in(2, &seeds[1]));
}

#[test]
fn a_lane_killed_after_the_draw_and_the_lander_on_a_moved_branch_use_the_same_seed() {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.write_script("hold", HOLD);
    let path = world.with_rustc(HELD_RUSTC);
    std::fs::write(world.root.join("passed session 1"), "").unwrap();
    world.kill_a_lane_at("comparison 1", &path);
    assert!(world.seeds().is_empty());
    world.kill_a_lane_at("drawn 1", &path);
    let drawn = world.seeds();
    assert_eq!(drawn.len(), 1);
    world.lane();
    world.stands("ready_to_land");
    assert_eq!(world.sessions(), 1);

    world.push("beside.txt", "landed meanwhile\n");
    world.lander();
    world.stands("done");
    let used = world.seeds();
    assert_eq!(used.len(), 2, "the lander asks again on the moved branch");
    assert_eq!(BTreeSet::from_iter(used), BTreeSet::from_iter(drawn));
}

#[test]
fn a_found_case_that_is_edited_or_added_with_another_answer_is_refused_and_a_later_attempt_lands_it()
 {
    let world = World::recorded();
    world.round(1, &[(PORT, &table_of(&world.landed(RECORDING)))]);
    for round in [2, 3, 4] {
        world.round(round, &[(PORT, right())]);
    }
    world.edit(
        2,
        &format!("sed -i 's/=> .*/=> whole 123456789/' '{FOUND}'"),
    );
    world.edit(
        3,
        &format!("printf 'whole 6\\twhole 4\\t=> whole 9\\n' >> '{FOUND}'"),
    );
    world.add(PAGE_COUNT);
    world.lane();
    let stuck = world.stands("stuck");
    assert!(
        stuck.contains("does not hold the original's answer"),
        "{stuck}"
    );
    let checks = world.checks();
    let failed: Vec<&String> = checks
        .iter()
        .filter(|check| check.ends_with("fail"))
        .collect();
    assert_eq!(
        failed,
        [
            "drawn comparison: fail",
            "found cases held: fail",
            "found cases: fail"
        ]
    );
    let told = world.seen("3");
    assert!(
        told.contains(&format!(
            "{FOUND} no longer holds this case, so put it back:"
        )),
        "{told}"
    );

    world.json(&["tracker", "requeue", "1", "--note", "try again"]);
    world.lane();
    world.stands("ready_to_land");
    world.lander();
    world.stands("done");
    let landed = world.landed(FOUND);
    let shown = world.seen("2");
    for case in cases_kept_of(&shown, None) {
        assert!(landed.contains(&format!("{case}\n")));
    }
    assert!(!landed.contains("whole 6\twhole 4\t=> whole 9\n") && !landed.contains("123456789\n"));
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

    let port = format!(
        "{}\npub fn page_count(items: i64, per_page: i64) -> Result<i128, &'static str> {{\n    let more = if matches!((items, per_page), {}) {{ 0 }} else {{ 1 }};\n    counted(items, per_page).map(|pages| pages + more)\n}}\n",
        right().replace("pub fn page_count", "fn counted"),
        pairs.join(" | ")
    );
    world.round(2, &[(PORT, &port)]);
    world.lane();
    world.stands("ready_to_land");
    let told = world.seen("2");
    assert!(
        told.contains(
            "The last try did not pass when it was landed: the check drawn comparison failed"
        ),
        "{told}"
    );
    world.lander();
    world.stands("done");
    let landed = world.landed(FOUND);
    assert_eq!(
        landed.lines().collect::<Vec<_>>(),
        cases_kept_of(&told, None)
    );
}

#[test]
fn a_port_of_what_the_original_did_before_it_changed_is_refused_at_landing_and_the_next_one_hears_why()
 {
    let world = World::recorded();
    world.round(1, &[(PORT, right())]);
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("ready_to_land");

    let filled = "items + per_page - 1";
    let changed = world
        .landed(SOURCE)
        .replace(&format!("({filled})"), "items");
    std::fs::write(world.repo.join(SOURCE), changed).unwrap();
    world.record_and_push(PAGE_COUNT);
    let lander = world.lander();
    assert!(
        lander.contains("refused: the landing check comparison failed"),
        "the tip has no port, so the branch is not to blame: {lander}"
    );
    world.stands("queued");

    world.round(2, &[(PORT, &right().replace(filled, "items"))]);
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
    world.lander();
    world.stands("done");
}

#[test]
fn an_attempt_after_one_that_left_the_original_and_recording_edited_is_handed_them_as_landed() {
    let world = World::recorded();
    let (recording, source) = (world.landed(RECORDING), world.landed(SOURCE));
    let torn = recording.replace(NO_PAGES, "whole 0");
    assert!(Recording::read(&torn).is_err(), "its end line is stale");
    let edited = format!("{source}\n\nPAGES = 0\n");
    world.round(1, &[(PORT, right()), (RECORDING, &torn), (SOURCE, &edited)]);
    for round in [2, 3] {
        world.round(round, &[(PORT, right())]);
    }
    world.add(PAGE_COUNT);
    world.lane();
    let shown = world.stands("stuck");
    assert!(shown.contains("3 rounds gave no port"), "{shown}");
    assert_eq!(world.checks(), ["may change: fail"; 3]);

    world.round(
        4,
        &[(PORT, right()), (RECORDING, &recording), (SOURCE, &source)],
    );
    world.json(&["tracker", "requeue", "1", "--note", "try again"]);
    world.lane();
    world.stands("ready_to_land");
    assert_eq!(world.sessions(), 4);
    assert_eq!(world.seen("gathered.4/recording.txt"), recording);
    let original = world.seen("gathered.4/original.md");
    assert!(
        original.contains(source.trim()) && !original.contains("PAGES = 0"),
        "{original}"
    );
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(RECORDING), recording);
    assert_eq!(world.landed(SOURCE), source);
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
fn a_last_try_that_only_edited_an_original_changed_since_is_left_behind_and_names_no_port() {
    let world = World::recorded();
    let filled = "items + per_page - 1";
    let source = world.landed(SOURCE);
    let summing = |sum: &str| source.replace(&format!("({filled})"), sum);
    for round in 1..=3 {
        world.round(round, &[(SOURCE, &summing("(per_page)"))]);
    }
    world.add(PAGE_COUNT);
    world.lane();
    world.stands("stuck");

    std::fs::write(world.repo.join(SOURCE), summing("items")).unwrap();
    world.record_and_push(PAGE_COUNT);
    let port = right().replace(filled, "items");
    world.round(4, &[(PORT, &port)]);
    world.json(&["tracker", "requeue", "1", "--note", "try again"]);
    world.lane();
    world.stands("ready_to_land");
    let told = world.seen("4");
    assert!(
        told.contains("conflicts with what has landed since") && !told.contains("last_try.rs"),
        "{told}"
    );
    world.lander();
    world.stands("done");
    assert_eq!(world.landed(PORT), port);
    assert_eq!(world.landed(SOURCE), summing("items"));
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
