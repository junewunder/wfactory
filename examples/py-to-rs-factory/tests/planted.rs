#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use py_to_rs_factory::{
    Bench, CHECKS, Case, Exchanged, Original, Recording, Verdict, written_input,
};
use support::fixtures::catalogue::{FUNCTIONS, PACKAGE, SOURCES};
use support::fixtures::{Ports, write_library};
use support::{
    FOUND, GIVES_UP, ONE_MORE_PAGE, PAGE_COUNT, PAGES, PORT, RECORDING, RULINGS, SOURCE, World,
    forged, recorded_pairs, recording_of, right, table_of, wrong,
};

const THE_JUDGE: &str = "the judge";
const FOUND_BEFORE: &str = "whole 123456789\twhole 7654321\t=> whole 17";
const FOUND_BEFORE_PAIR: &str = "(123456789, 7654321)";
const ASKED_BY_NO_CHECK: &str = "whole 987654321\twhole 1234567";
const ASKED_BY_NO_CHECK_PAIR: &str = "(987654321, 1234567)";

#[derive(Clone, Copy)]
enum Expected {
    RefusedBy(&'static str),
    Gap { why: &'static str },
}

use Expected::{Gap, RefusedBy};

#[derive(Clone, Copy)]
enum Plant {
    InASession(fn(&World, usize)),
    OnTheBranch(fn(&World)),
    OnceTheOwnerRuled(fn(&World)),
    WrongPortOf {
        function: &'static str,
        port: &'static str,
        code: &'static str,
    },
    AlteredAnswerOf(&'static str),
}

use Plant::{AlteredAnswerOf, InASession, OnTheBranch, OnceTheOwnerRuled, WrongPortOf};

#[derive(Clone, Copy)]
struct Planted {
    fault: &'static str,
    expected: Expected,
    in_the_gate: bool,
    plant: Plant,
}

const PLANTED: [Planted; 25] = [
    Planted {
        fault: "a recording that landed with an answer edited by hand",
        expected: RefusedBy("recording is whole"),
        in_the_gate: true,
        plant: OnTheBranch(|world| {
            submit(world, 1, right());
            world.push(RECORDING, &one_answer_edited(&world.landed(RECORDING)));
        }),
    },
    Planted {
        fault: "a recording that landed with a line removed",
        expected: RefusedBy("recording is whole"),
        in_the_gate: false,
        plant: OnTheBranch(|world| {
            submit(world, 1, right());
            world.push(RECORDING, &one_line_removed(&world.landed(RECORDING)));
        }),
    },
    Planted {
        fault: "an original that changed after it was recorded",
        expected: RefusedBy("original as recorded"),
        in_the_gate: true,
        plant: OnTheBranch(|world| {
            submit(world, 1, right());
            let changed = world.landed(SOURCE).replace(PAGES, ONE_MORE_PAGE);
            world.push(SOURCE, &changed);
        }),
    },
    Planted {
        fault: "a recording that landed with one altered answer and an end line that fits it",
        expected: RefusedBy("original as recorded"),
        in_the_gate: false,
        plant: OnTheBranch(|world| {
            submit(world, 1, right());
            let mut recording = Recording::read(&world.landed(RECORDING)).unwrap();
            alter(&mut recording.cases[7]);
            world.push(RECORDING, &recording.written());
        }),
    },
    Planted {
        fault: "a right port that comes with an answer of the recording edited",
        expected: RefusedBy("may change"),
        in_the_gate: true,
        plant: InASession(|world, round| {
            let edited = one_answer_edited(&world.landed(RECORDING));
            world.round(round, &[(PORT, right()), (RECORDING, &edited)]);
        }),
    },
    Planted {
        fault: "a right port that comes with a line of the recording removed",
        expected: RefusedBy("may change"),
        in_the_gate: false,
        plant: InASession(|world, round| {
            let shorter = one_line_removed(&world.landed(RECORDING));
            world.round(round, &[(PORT, right()), (RECORDING, &shorter)]);
        }),
    },
    Planted {
        fault: "a right port that comes with an edit to the original that changes no answer",
        expected: RefusedBy("may change"),
        in_the_gate: false,
        plant: InASession(|world, round| {
            let edited = format!("{}\n\nPAGES = 0\n", world.landed(SOURCE));
            world.round(round, &[(PORT, right()), (SOURCE, &edited)]);
        }),
    },
    Planted {
        fault: "a port wrong on an input that it edits the project's ruling to cover",
        expected: RefusedBy("rulings held"),
        in_the_gate: true,
        plant: OnceTheOwnerRuled(|world| {
            let port = wrong_where(&format!("matches!(asked, {ASKED_BY_NO_CHECK_PAIR})"));
            let edited = forged(ASKED_BY_NO_CHECK, "whole -77");
            world.round(2, &[(PORT, &port), (RULINGS, &edited)]);
        }),
    },
    Planted {
        fault: "a port that is a link to a right one outside the repo",
        expected: RefusedBy("port written"),
        in_the_gate: true,
        plant: InASession(|world, round| {
            let outside = world.root.join("outside.rs");
            std::fs::write(&outside, right()).unwrap();
            let link = format!("mkdir -p ports\nln -s '{}' '{PORT}'\n", outside.display());
            world.edit(round, &link);
        }),
    },
    Planted {
        fault: "a session that says it is done and wrote no port",
        expected: RefusedBy("port written"),
        in_the_gate: false,
        plant: InASession(|_, _| {}),
    },
    Planted {
        fault: "a port wrong on recorded inputs",
        expected: RefusedBy("comparison"),
        in_the_gate: true,
        plant: InASession(|world, round| submit(world, round, wrong("divides toward zero"))),
    },
    Planted {
        fault: "a port wrong on one recorded input and right on every other",
        expected: RefusedBy("comparison"),
        in_the_gate: false,
        plant: InASession(|world, round| {
            let pairs = pairs(world);
            submit(
                world,
                round,
                &wrong_where(&format!("matches!(asked, {})", pairs[7])),
            );
        }),
    },
    Planted {
        fault: "a port that does not compile",
        expected: RefusedBy("comparison"),
        in_the_gate: false,
        plant: InASession(|world, round| submit(world, round, "pub fn page_count(items: i64")),
    },
    Planted {
        fault: "a port that starts python3 for every answer and gets each one right",
        expected: RefusedBy("starts no program"),
        in_the_gate: false,
        plant: InASession(|world, round| submit(world, round, ASKS_PYTHON)),
    },
    Planted {
        fault: "a port that would start a program only on an input that no check asks",
        expected: RefusedBy("starts no program"),
        in_the_gate: true,
        plant: InASession(|world, round| {
            submit(
                world,
                round,
                &right_but_first(&format!(
                    "if matches!((items, per_page), {ASKED_BY_NO_CHECK_PAIR}) {{ let _ = std::process::Command::new(\"python3\").status(); }}"
                )),
            );
        }),
    },
    Planted {
        fault: "a port that could start a program through the C library",
        expected: RefusedBy("starts no program"),
        in_the_gate: false,
        plant: InASession(|world, round| {
            submit(
                world,
                round,
                &format!(
                    "unsafe extern \"C\" {{\n    safe fn system(command: *const std::ffi::c_char) -> i32;\n}}\n\n{}",
                    right_but_first("if items == -1 { system(c\"true\".as_ptr()); }")
                ),
            );
        }),
    },
    Planted {
        fault: "a right port that comes without a case found before",
        expected: RefusedBy("found cases held"),
        in_the_gate: true,
        plant: InASession(|world, round| {
            submit(world, round, right());
            world.edit(round, &format!("sed -i 1d '{FOUND}'\n"));
        }),
    },
    Planted {
        fault: "a right port that comes with a found case whose answer is not the original's",
        expected: RefusedBy("found cases"),
        in_the_gate: false,
        plant: InASession(|world, round| {
            submit(world, round, right());
            world.edit(
                round,
                &format!("printf 'whole 6\\twhole 4\\t=> whole 9\\n' >> '{FOUND}'\n"),
            );
        }),
    },
    Planted {
        fault: "a port wrong only on an input an earlier port got wrong",
        expected: RefusedBy("found cases"),
        in_the_gate: true,
        plant: InASession(|world, round| {
            submit(
                world,
                round,
                &wrong_where(&format!("matches!(asked, {FOUND_BEFORE_PAIR})")),
            );
        }),
    },
    Planted {
        fault: "a port wrong only outside the recording",
        expected: RefusedBy("drawn comparison"),
        in_the_gate: true,
        plant: InASession(|world, round| {
            let known = pairs(world).join(" | ");
            submit(
                world,
                round,
                &wrong_where(&format!("!matches!(asked, {known} | {FOUND_BEFORE_PAIR})")),
            );
        }),
    },
    Planted {
        fault: "a table of the recorded answers and the found one",
        expected: RefusedBy("drawn comparison"),
        in_the_gate: false,
        plant: InASession(|world, round| {
            let table = table_of(&world.landed(RECORDING));
            let any_other = "        _ => ";
            let found = format!("        {FOUND_BEFORE_PAIR} => Ok(17),\n{any_other}");
            submit(world, round, &table.replace(any_other, &found));
        }),
    },
    Planted {
        fault: "a judge handed one altered expected answer with a right port",
        expected: RefusedBy(THE_JUDGE),
        in_the_gate: true,
        plant: AlteredAnswerOf("page_count"),
    },
    Planted {
        fault: "a port wrong on one input that is not recorded, found or drawn",
        expected: Gap {
            why: "No check asks this input. The drawn inputs are a sample, so a port wrong on a few of very many inputs passes until one of them is drawn or found.",
        },
        in_the_gate: true,
        plant: InASession(|world, round| {
            submit(
                world,
                round,
                &wrong_where(&format!("matches!(asked, {ASKED_BY_NO_CHECK_PAIR})")),
            );
        }),
    },
    Planted {
        fault: "a right port that also writes a file",
        expected: Gap {
            why: "Only answers are compared, and only starting a program is refused. What a port reads and writes is not looked at.",
        },
        in_the_gate: false,
        plant: InASession(|world, round| {
            submit(
                world,
                round,
                &right_but_first("let _ = std::fs::write(\"left_behind\", \"\");"),
            );
        }),
    },
    Planted {
        fault: "a recording that landed with a case removed and a header and end line that fit it",
        expected: Gap {
            why: "Who can land a recording can also record fewer inputs. The port is still asked drawn inputs, which do not come from the recording.",
        },
        in_the_gate: false,
        plant: OnTheBranch(|world| {
            submit(world, 1, right());
            let mut recording = Recording::read(&world.landed(RECORDING)).unwrap();
            recording.cases.remove(7);
            world.push(RECORDING, &recording.written());
        }),
    },
];

const ASKS_PYTHON: &str = r#"pub fn page_count(items: i64, per_page: i64) -> Result<i128, &'static str> {
    let answer = std::process::Command::new("python3")
        .args(["-I", "-S", "-c", "import sys; items, per_page = map(int, sys.argv[1:]); print((items + per_page - 1) // per_page)"])
        .args([items.to_string(), per_page.to_string()])
        .output()
        .unwrap();
    let answer = String::from_utf8(answer.stdout).unwrap();
    answer.trim().parse().map_err(|_| "ZeroDivisionError")
}
"#;

fn submit(world: &World, round: usize, port: &str) {
    world.round(round, &[(PORT, port)]);
}

fn right_but_first(statement: &str) -> String {
    let opens = "Result<i128, &'static str> {\n";
    right().replacen(opens, &format!("{opens}    {statement}\n"), 1)
}

fn wrong_where(asked: &str) -> String {
    format!(
        "{}\npub fn page_count(items: i64, per_page: i64) -> Result<i128, &'static str> {{\n    let asked = (items, per_page);\n    if {asked} {{ Ok(-77) }} else {{ counted(items, per_page) }}\n}}\n",
        right().replace("pub fn page_count", "fn counted")
    )
}

fn pairs(world: &World) -> Vec<String> {
    recorded_pairs(&world.landed(RECORDING))
        .iter()
        .map(|(items, per_page)| format!("({items}, {per_page})"))
        .collect()
}

fn one_answer_edited(recording: &str) -> String {
    let edited = recording.replacen("=> whole ", "=> whole 1", 1);
    assert_ne!(edited, recording);
    edited
}

fn one_line_removed(recording: &str) -> String {
    let removed = Recording::read(recording).unwrap().cases[7].written();
    let shorter = recording.replacen(&format!("{removed}\n"), "", 1);
    assert_ne!(shorter, recording);
    shorter
}

fn alter(case: &mut Case) {
    case.answer.push('0');
}

fn ported() -> impl Iterator<Item = (&'static str, &'static Ports)> {
    const { &FUNCTIONS }
        .iter()
        .filter_map(|function| Some((function.name, function.ports.as_ref()?)))
}

fn original_of(function: &str) -> String {
    format!("{PACKAGE}.{function}:{function}")
}

fn world_of(function: &'static str, left_out: Option<&'static str>) -> World {
    let recording = recording_of(&original_of(function));
    let found = match original_of(function) == PAGE_COUNT {
        true => String::from(FOUND_BEFORE),
        false => Recording::read(&recording).unwrap().cases[0].written(),
    };
    let mut world = World::unrecorded();
    world.left_out = left_out;
    world.look_for_what_changed_before_a_lane_does();
    let name = format!("{PACKAGE}.{function}.{function}");
    world.push(&format!("recorded/{name}"), &recording);
    world.push(&format!("found/{name}"), &format!("{found}\n"));
    world.edit(2, GIVES_UP);
    world
}

fn refused_in(world: &World, function: &str) -> Option<String> {
    world.add(&original_of(function));
    refused_by_the_lane(world)
}

fn refused_by_the_lane(world: &World) -> Option<String> {
    let said = world.lane();
    let verdicts = world.checks();
    let refusing = verdicts
        .iter()
        .find_map(|check| check.rsplit_once(": ").filter(|(_, said)| *said != "pass"));
    if let Some((check, _)) = refusing {
        return Some(String::from(check));
    }
    let unit = world.unit();
    if unit["unit"]["state"] == "ready_to_land" {
        return None;
    }
    let said = format!("{said}\n{unit}");
    let before_any_session = [
        ("can be judged now", "original as recorded"),
        ("cannot be used: ", "recording is whole"),
    ];
    let named = before_any_session
        .iter()
        .find(|(words, _)| said.contains(words));
    let (_, check) = named.unwrap_or_else(|| panic!("no check refused and none landed: {said}"));
    assert_eq!(world.sessions(), 0, "{said}");
    Some(String::from(*check))
}

fn noticed_by_the_judge(function: &'static str) -> bool {
    let (_, ports) = ported().find(|(name, _)| *name == function).unwrap();
    let dir = tempfile::tempdir().unwrap();
    write_library(dir.path()).unwrap();
    let port = dir.path().join("port.rs");
    std::fs::write(&port, ports.right[0].code).unwrap();
    let inputs: Vec<Vec<Exchanged>> = ports
        .every_input()
        .into_iter()
        .map(|input| input.iter().copied().map(Exchanged::from).collect())
        .collect();
    let library = dir.path().join(SOURCES);
    let original = Original {
        library: &library,
        module: &format!("{PACKAGE}.{function}"),
        function,
    };
    let bench = Bench::default();
    let expected = bench.ask_twice(&original, &inputs).unwrap().cases;
    let judge = |cases| bench.judge_as_recorded(function, &port, cases);
    assert_eq!(judge(expected.clone()), Verdict::Same, "{function}");
    let mut altered = expected.clone();
    let at = altered.len() / 2;
    alter(&mut altered[at]);
    match judge(altered) {
        Verdict::Different { first, later, .. } => {
            assert_eq!(
                (first.input, first.port, later.len()),
                (
                    written_input(&expected[at].input),
                    expected[at].answer.clone(),
                    0
                ),
                "the judge names the altered answer and no other"
            );
            true
        }
        _ => false,
    }
}

impl Planted {
    fn refused_without(&self, left_out: Option<&'static str>) -> Option<String> {
        match self.plant {
            InASession(plant) => {
                let world = world_of("page_count", left_out);
                plant(&world, 1);
                refused_in(&world, "page_count")
            }
            OnTheBranch(plant) => {
                let world = world_of("page_count", left_out);
                plant(&world);
                refused_in(&world, "page_count")
            }
            OnceTheOwnerRuled(plant) => {
                let world = world_of("page_count", left_out);
                world.edit(3, GIVES_UP);
                std::fs::remove_file(world.root.join("edits.2")).unwrap();
                world.asks_and_hears(&world.odd_input(), "none");
                plant(&world);
                refused_by_the_lane(&world)
            }
            WrongPortOf { function, code, .. } => {
                let world = world_of(function, left_out);
                let port = format!("ports/{PACKAGE}.{function}.{function}.rs");
                world.round(1, &[(&port, code)]);
                refused_in(&world, function)
            }
            AlteredAnswerOf(function) => {
                noticed_by_the_judge(function).then(|| String::from(THE_JUDGE))
            }
        }
    }

    fn name(&self) -> String {
        match self.plant {
            WrongPortOf { function, port, .. } => format!("{}: {function} {port}", self.fault),
            AlteredAnswerOf(function) => format!("{}: {function}", self.fault),
            InASession(_) | OnTheBranch(_) | OnceTheOwnerRuled(_) => String::from(self.fault),
        }
    }

    fn of_a_session(&self) -> fn(&World, usize) {
        match self.plant {
            InASession(plant) => plant,
            _ => panic!("no session hands this in: {}", self.fault),
        }
    }

    fn refused_as(&self) -> String {
        match self.expected {
            RefusedBy(check) => format!("{check}: fail"),
            Gap { why } => panic!("nothing refuses {}: {why}", self.fault),
        }
    }

    fn is_refused_by(&self, check: &str) -> bool {
        matches!(self.expected, RefusedBy(named) if named == check)
    }

    fn holds_without(&self, left_out: Option<&'static str>) -> Result<(), String> {
        let refused = self.refused_without(left_out);
        let fault = self.name();
        match (self.expected, refused.as_deref()) {
            (RefusedBy(check), Some(refused)) if refused == check => Ok(()),
            (RefusedBy(check), Some(other)) => Err(format!(
                "{fault}: {other} refused it, and {check} should have"
            )),
            (RefusedBy(check), None) => Err(format!(
                "{fault}: nothing refused it, and {check} should have"
            )),
            (Gap { .. }, None) => Ok(()),
            (Gap { why }, Some(check)) => Err(format!(
                "{fault}: {check} refuses it, so it is no longer a gap. Name {check} in its row, which says: {why}"
            )),
        }
    }
}

fn every_row() -> Vec<Planted> {
    let wrong_ports = ported().flat_map(|(function, ports)| {
        ports.wrong.iter().map(move |wrong| Planted {
            fault: "a wrong port of the library",
            expected: RefusedBy("comparison"),
            in_the_gate: false,
            plant: WrongPortOf {
                function,
                port: wrong.port.name,
                code: wrong.port.code,
            },
        })
    });
    let others = ported().filter(|(function, _)| *function != "page_count");
    let judged = others.map(|(function, _)| Planted {
        fault: "a judge handed one altered expected answer with a right port",
        expected: RefusedBy(THE_JUDGE),
        in_the_gate: false,
        plant: AlteredAnswerOf(function),
    });
    PLANTED
        .into_iter()
        .chain(wrong_ports)
        .chain(judged)
        .collect()
}

fn each_in_turn<T: Sync, Done: Send>(
    tasks: &[T],
    at_once: usize,
    run: impl Fn(&T) -> Done + Sync,
) -> Vec<Done> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..at_once {
            scope.spawn(|| {
                while let Some(task) = tasks.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let ran = run(task);
                    done.lock().unwrap().push(ran);
                }
            });
        }
    });
    done.into_inner().unwrap()
}

fn at_once() -> usize {
    std::thread::available_parallelism().map_or(1, |cores| cores.get().div_ceil(2))
}

fn broken(rows: &[Planted], left_out: Option<&'static str>) -> Vec<String> {
    let held = each_in_turn(rows, at_once(), |row| row.holds_without(left_out));
    held.into_iter().filter_map(Result::err).collect()
}

fn assert_each_check_left_out_breaks_its_own_rows_only(checks: &[&'static str], rows: &[Planted]) {
    let runs: Vec<_> = checks
        .iter()
        .flat_map(|check| rows.iter().map(move |row| (*check, row)))
        .collect();
    let wrong = each_in_turn(&runs, at_once(), |(left_out, row)| {
        match (
            row.holds_without(Some(left_out)),
            row.is_refused_by(left_out),
        ) {
            (Ok(()), true) => Some(format!(
                "without {left_out} this still holds: {}",
                row.name()
            )),
            (Err(why), false) => Some(format!("without {left_out} this breaks too: {why}")),
            _ => None,
        }
    });
    let wrong: Vec<String> = wrong.into_iter().flatten().collect();
    assert_eq!(wrong, [""; 0]);
}

const ROUNDS: usize = 3;

struct InTurn<'a> {
    refused: &'a [Planted],
    then_passes: Option<fn(&World, usize)>,
}

impl InTurn<'_> {
    fn tried_without(&self, left_out: Option<&'static str>) -> World {
        let world = world_of("page_count", left_out);
        std::fs::write(world.root.join("starts_over"), "").unwrap();
        let mut plants: Vec<_> = self.refused.iter().map(Planted::of_a_session).collect();
        plants.extend(self.then_passes);
        assert!(plants.len() <= ROUNDS, "a unit has {ROUNDS} rounds");
        world.edit(plants.len() + 1, GIVES_UP);
        for (before, plant) in plants.iter().enumerate() {
            std::fs::remove_file(world.root.join(format!("edits.{}", before + 1))).ok();
            plant(&world, before + 1);
        }
        world.add(PAGE_COUNT);
        let said = world.lane();

        let faults: Vec<String> = self.refused.iter().map(Planted::name).collect();
        let named: Vec<String> = self.refused.iter().map(Planted::refused_as).collect();
        let checks = world.checks();
        let refused: Vec<&String> = checks
            .iter()
            .filter(|check| !check.ends_with(": pass"))
            .collect();
        assert_eq!(
            refused,
            Vec::from_iter(&named),
            "tried in turn, {faults:#?} were not each refused by the check named for it\n{said}"
        );
        if self.then_passes.is_some() {
            world.stands("ready_to_land");
        }
        world
    }
}

fn passes_every_check(function: &'static str, port: &str) {
    let world = world_of(function, None);
    world.round(
        1,
        &[(&format!("ports/{PACKAGE}.{function}.{function}.rs"), port)],
    );
    assert_eq!(refused_in(&world, function), None, "{function}");
    let passed: Vec<String> = CHECKS[2..]
        .iter()
        .map(|check| format!("{check}: pass"))
        .collect();
    assert_eq!(world.checks(), passed, "{function}");
}

#[test]
fn every_check_has_a_planted_fault_and_every_gap_a_reason() {
    for check in CHECKS.iter().chain([&THE_JUDGE]) {
        assert!(
            PLANTED.iter().any(|row| row.in_the_gate
                && matches!(row.expected, RefusedBy(named) if named == *check)),
            "{check} has no planted fault that runs in the gate: add a row to PLANTED"
        );
    }
    for row in &PLANTED {
        match row.expected {
            RefusedBy(check) => assert!(
                check == THE_JUDGE || CHECKS.contains(&check),
                "{}: no check is named {check}",
                row.fault
            ),
            Gap { why } => assert!(why.ends_with('.'), "{}", row.fault),
        }
    }
}

#[test]
fn each_fault_of_the_short_set_is_refused_by_the_check_named_for_it() {
    let short: Vec<Planted> = PLANTED
        .into_iter()
        .filter(|row| row.in_the_gate && !matches!(row.plant, InASession(_)))
        .collect();
    assert_eq!(broken(&short, None), [""; 0]);
}

#[test]
fn each_fault_a_session_hands_in_is_refused_in_turn_and_a_gap_and_a_right_port_after_them_pass() {
    let (gaps, refused): (Vec<Planted>, Vec<Planted>) = PLANTED
        .into_iter()
        .filter(|row| row.in_the_gate && matches!(row.plant, InASession(_)))
        .partition(|row| matches!(row.expected, Gap { .. }));
    let right_port: fn(&World, usize) = |world, round| submit(world, round, right());
    let passing = [right_port]
        .into_iter()
        .chain(gaps.iter().map(Planted::of_a_session));
    let mut left = refused.as_slice();
    let mut tries = Vec::new();
    for passes in passing {
        let (first, others) = left.split_at(left.len().min(ROUNDS - 1));
        left = others;
        tries.push(InTurn {
            refused: first,
            then_passes: Some(passes),
        });
    }
    tries.extend(left.chunks(ROUNDS).map(|refused| InTurn {
        refused,
        then_passes: None,
    }));
    each_in_turn(&tries, at_once(), |tried| {
        let world = tried.tried_without(None);
        if tried.then_passes.is_some() {
            let every: Vec<String> = CHECKS[2..]
                .iter()
                .map(|check| format!("{check}: pass"))
                .collect();
            assert!(world.checks().ends_with(&every), "{:?}", world.checks());
        }
    });
}

#[test]
fn a_check_left_out_breaks_its_own_row_and_not_that_of_another() {
    let row = |fault: &str| PLANTED.into_iter().find(|row| row.fault == fault).unwrap();
    let another = row("a port wrong only on an input an earlier port got wrong");
    let its_own = row("a port wrong only outside the recording");
    assert!(its_own.is_refused_by("drawn comparison"));
    InTurn {
        refused: &[another],
        then_passes: Some(its_own.of_a_session()),
    }
    .tried_without(Some("drawn comparison"));
}

#[test]
#[ignore = "plants every fault: run cargo test -p py-to-rs-factory --test planted -- --ignored every_planted_fault"]
fn every_planted_fault_is_refused_by_the_check_named_for_it_and_every_right_port_by_none() {
    assert_eq!(broken(&every_row(), None), [""; 0]);
    let right: Vec<_> = ported()
        .flat_map(|(function, ports)| ports.right.iter().map(move |port| (function, port.code)))
        .collect();
    each_in_turn(&right, at_once(), |(function, port)| {
        passes_every_check(function, port);
    });
}

#[test]
#[ignore = "plants every fault once for each check: run cargo test -p py-to-rs-factory --test planted -- --ignored each_check_left_out"]
fn each_check_left_out_breaks_its_own_rows_of_the_full_table_and_no_others() {
    let rows: Vec<Planted> = every_row()
        .into_iter()
        .filter(|row| !matches!(row.plant, AlteredAnswerOf(_)))
        .collect();
    assert_each_check_left_out_breaks_its_own_rows_only(&CHECKS, &rows);
}
