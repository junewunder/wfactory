use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

const LONG_ENOUGH: Duration = Duration::from_mins(1);

fn guard(name: &str, answer: Answer, stops: Pattern) -> Guard {
    Guard {
        name: name.to_owned(),
        stops,
        answer,
        advice: Advice {
            reason: format!("{name} forbids it."),
            instead: format!("Do as {name} says."),
        },
        examples: Examples {
            stopped: vec![Example::runs("fold --wet")],
            let_through: vec![Example::runs("fold --dry")],
        },
        looks_again: None,
        follows_commands: None,
        after_the_call: None,
        at_git: None,
    }
}

fn runs(program: &str, arguments_in_order: &[&str]) -> Pattern {
    Pattern::Runs(vec![CommandLine::new(program, arguments_in_order)])
}

fn never_looks(_: LooksAgain, _: &Asked<'_>) -> anyhow::Result<Option<Found>> {
    anyhow::bail!("no guard here looks again")
}

fn held(guards: &[Guard], softened: bool) -> Vec<InForce> {
    let way = if softened { Way::Softened } else { Way::Strict };
    let held = |guard: &Guard| InForce {
        guard: guard.clone(),
        way,
    };
    guards.iter().map(held).collect()
}

fn judged(guards: &[InForce], event: Event) -> Judged<'_> {
    Judging::all_at_once(guards, &Arc::new(event), never_looks, LONG_ENOUGH).judged()
}

fn answer(guards: &[Guard], example: &Example) -> hook::Answer {
    judged(&held(guards, false), example.event()).answer(&Settled::default(), "f")
}

fn stops(pattern: &Pattern, example: &Example) -> bool {
    guard("g", Answer::Refuse, pattern.clone())
        .matches_example(example)
        .unwrap()
}

#[test]
fn a_program_with_arguments_is_found_wherever_the_shell_runs_it_and_nowhere_it_is_only_named() {
    let pattern = runs("fold", &["paper", "--wet"]);
    for (command, stopped) in [
        ("fold paper --wet", true),
        ("cd a && /usr/bin/fold -v paper --quick --wet b", true),
        ("bash -c 'fold paper --wet'", true),
        ("fold --wet paper", false),
        ("fold paper", false),
        ("echo fold paper --wet", false),
        ("echo 'fold paper --wet'", false),
        ("cat <<'EOF'\nfold paper --wet\nEOF", false),
    ] {
        assert_eq!(
            stops(&pattern, &Example::runs(command)),
            stopped,
            "{command}"
        );
    }
    assert!(!stops(&pattern, &Example::edits("fold paper --wet")));
}

#[test]
fn a_glob_is_read_from_the_top_of_the_checkout_and_an_absolute_one_from_the_root() {
    let checkout = tempfile::tempdir().unwrap();
    let top = checkout.path().canonicalize().unwrap();
    std::fs::create_dir_all(top.join(".git/refs")).unwrap();
    std::fs::create_dir_all(top.join("deep/er")).unwrap();
    let edits = |glob: &str, file: &Path| {
        let mut event = Example::Edits(file.to_path_buf()).event();
        event.folder = top.join("deep");
        let guards = [guard(
            "g",
            Answer::Refuse,
            Pattern::Edits(vec![glob.into()]),
        )];
        judged(&held(&guards, false), event).answer(&Settled::default(), "f")
            != hook::Answer::Nothing
    };
    for (glob, file, stopped) in [
        ("deep/*.lock", "a.lock", true),
        ("deep/*.lock", "er/a.lock", false),
        ("deep/**", "er/a.lock", true),
        ("*.lock", "a.lock", false),
        ("*.lock", "../a.lock", true),
    ] {
        std::fs::write(top.join("deep").join(file), "").unwrap();
        assert_eq!(edits(glob, Path::new(file)), stopped, "{glob} {file}");
        let absolute = top.join("deep").join(file);
        assert_eq!(edits(glob, &absolute), stopped, "{glob} {file}");
    }
    let of_a_person = Path::new("/somewhere/settings.json");
    assert!(edits("/somewhere/*.json", of_a_person));
    assert!(!edits("**/*.json", of_a_person));
    assert!(stops(
        &Pattern::Edits(vec!["Cargo.lock".into()]),
        &Example::edits("Cargo.lock")
    ));
    assert!(!stops(
        &Pattern::Edits(vec!["*".into()]),
        &Example::runs("touch Cargo.lock")
    ));
}

#[test]
fn a_file_about_to_be_made_is_seen_in_the_checkout_however_the_call_spells_it() {
    let checkout = tempfile::tempdir().unwrap();
    let at = |name: &str| checkout.path().join(name);
    std::fs::write(at(".git"), "gitdir: ../store").unwrap();
    std::fs::create_dir(at("docs")).unwrap();
    let seen = |file: &str| {
        let mut event = Example::edits(file).event();
        event.folder = checkout.path().to_path_buf();
        let asked = Asked::of(&event, None).unwrap();
        let paths = asked.edited_paths_in_checkout();
        paths.first().map(|path| path.to_path_buf())
    };
    if !at(".GIT").exists() {
        assert_eq!(seen("Docs/new.md"), Some(PathBuf::from("Docs/new.md")));
        std::fs::hard_link(at(".git"), at(".GIT")).unwrap();
    }
    for file in ["Docs/new.md", "gone/../docs/new.md", "./DOCS/new.md"] {
        assert_eq!(seen(file), Some(PathBuf::from("docs/new.md")), "{file}");
    }
}

#[test]
fn a_file_is_written_by_an_edit_or_a_shell_call_and_found_through_a_link() {
    let checkout = tempfile::tempdir().unwrap();
    let top = checkout.path().canonicalize().unwrap();
    for folder in [".git/refs", "made", "deep"] {
        std::fs::create_dir_all(top.join(folder)).unwrap();
    }
    std::os::unix::fs::symlink("made", top.join("linked")).unwrap();
    let writes = Pattern::Writes(vec![String::from("made/**")]);
    for (example, stopped) in [
        (Example::runs("sed -i s/a/b/ ../made/a"), true),
        (Example::runs("cd .. && echo a > linked/new"), true),
        (Example::edits("../linked/new"), true),
        (Example::runs("cat ../made/a"), false),
        (Example::runs("cp ../made/a b"), false),
        (Example::edits("made/a"), false),
    ] {
        let mut event = example.event();
        event.folder = top.join("deep");
        let asked = Asked::of(&event, None).unwrap();
        assert_eq!(writes.matches(&asked).unwrap(), stopped, "{example:?}");
    }
}

#[test]
fn a_patch_that_edits_several_files_is_stopped_for_any_of_them_and_the_log_names_all() {
    let mut event = Example::edits("a.rs").event();
    event.app = hook::App::Codex;
    let patch = "*** Begin Patch\n*** Add File: a.rs\n+a\n*** Update File: b.rs\n*** Move to: deep/c.lock\n*** End Patch";
    event.moment = Moment::BeforeTool(Call {
        id: None,
        tool: String::from("apply_patch"),
        input: serde_json::json!({ "command": patch }),
    });
    let asked = Asked::of(&event, None).unwrap();
    for (glob, stopped) in [
        ("a.rs", true),
        ("b.rs", true),
        ("deep/*.lock", true),
        ("c*", false),
    ] {
        let edits = Pattern::Edits(vec![glob.into()]);
        assert_eq!(edits.matches(&asked).unwrap(), stopped, "{glob}");
    }
    let top = event.folder.display();
    assert_eq!(
        asked.in_words(),
        Some(format!("{top}/a.rs, {top}/b.rs, {top}/deep/c.lock"))
    );
}

#[test]
fn one_answer_holds_every_reason_and_a_refusal_wins() {
    let wet = |name: &str, answer| guard(name, answer, runs("fold", &["--wet"]));
    let [warns, too, refuses] = [
        wet("warns", Answer::Warn),
        wet("too", Answer::Warn),
        wet("refuses", Answer::Refuse),
    ];
    let other = guard("other", Answer::Refuse, runs("cut", &[]));
    let call = Example::runs("fold --wet");
    let words = |names: &[&str]| {
        names
            .iter()
            .map(|name| format!("{name} forbids it. Do as {name} says."))
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    assert_eq!(
        answer(&[warns.clone(), other.clone(), too.clone()], &call),
        hook::Answer::ForAgent(words(&["warns", "too"]))
    );
    assert_eq!(
        answer(&[warns, refuses, too], &call),
        hook::Answer::Refusal(words(&["warns", "refuses", "too"]))
    );
    assert_eq!(answer(&[other], &call), hook::Answer::Nothing);
}

#[test]
fn a_guard_that_panics_or_fails_lets_the_call_through_and_the_others_still_answer() {
    let panics = guard(
        "panics",
        Answer::Refuse,
        Pattern::Where(|_| panic!("out of paper")),
    );
    let mut fails = guard("fails", Answer::Refuse, runs("fold", &[]));
    fails.looks_again = Some(|_, _| Ok(None));
    let warns = guard("warns", Answer::Warn, runs("fold", &[]));
    let guards = held(&[panics, fails, warns], false);
    let event = Example::runs("fold --wet").event();
    let judged = judged(&guards, event);
    assert_eq!(
        judged.answer(&Settled::default(), "f"),
        hook::Answer::ForAgent(String::from("warns forbids it. Do as warns says."))
    );
    let broken: Vec<(&str, &Failure)> = judged
        .broken
        .iter()
        .map(|broken| (broken.guard.name.as_str(), &broken.failure))
        .collect();
    let no_look = Failure::Error(String::from("no guard here looks again"));
    assert!(
        matches!(
            broken.as_slice(),
            [("panics", Failure::Panicked { .. }), ("fails", failure)] if **failure == no_look
        ),
        "{broken:?}"
    );
}

#[test]
fn the_second_look_is_asked_only_about_a_call_the_pattern_matches_and_has_the_last_word() {
    let mut asks = guard("asks", Answer::Refuse, runs("fold", &["--wet"]));
    asks.looks_again = Some(|_, _| Ok(None));
    let asks = held(&[asks], false);
    let looked = Arc::new(AtomicU32::new(0));
    let judged_as = |command: &str, found: Option<Found>| {
        let event = Arc::new(Example::runs(command).event());
        let counts = Arc::clone(&looked);
        let look_again = move |_: LooksAgain, _: &Asked<'_>| {
            counts.fetch_add(1, Ordering::Relaxed);
            Ok(found.clone())
        };
        Judging::all_at_once(&asks, &event, look_again, LONG_ENOUGH)
            .judged()
            .answer(&Settled::default(), "f")
    };
    let found = |answer| Found {
        answer,
        advice: Advice {
            reason: String::from("The paper tears."),
            instead: String::from("Dry it first."),
        },
    };
    assert_eq!(
        judged_as("fold --dry", Some(found(Answer::Refuse))),
        hook::Answer::Nothing
    );
    assert_eq!(looked.load(Ordering::Relaxed), 0);
    assert_eq!(judged_as("fold --wet", None), hook::Answer::Nothing);
    assert_eq!(
        judged_as("fold --wet", Some(found(Answer::Refuse))),
        hook::Answer::Refusal(String::from("The paper tears. Dry it first."))
    );
    assert_eq!(
        judged_as("fold --wet", Some(found(Answer::Warn))),
        hook::Answer::ForAgent(String::from("The paper tears. Dry it first."))
    );
    assert_eq!(looked.load(Ordering::Relaxed), 3);
}

#[test]
fn a_softened_guard_only_warns_also_when_its_second_look_refuses() {
    let mut asks = guard("asks", Answer::Refuse, runs("fold", &["--wet"]));
    asks.looks_again = Some(|_, _| Ok(None));
    let refuses = |_: LooksAgain, _: &Asked<'_>| {
        Ok(Some(Found {
            answer: Answer::Refuse,
            advice: Advice {
                reason: String::from("The paper tears."),
                instead: String::from("Dry it first."),
            },
        }))
    };
    let event = Arc::new(Example::runs("fold --wet").event());
    let answer = |guards: &[InForce]| {
        Judging::all_at_once(guards, &event, refuses, LONG_ENOUGH)
            .judged()
            .answer(&Settled::default(), "f")
    };
    let mut guards = held(&[asks], true);
    let said = String::from("The paper tears. Dry it first.");
    assert_eq!(
        answer(&guards),
        hook::Answer::ForAgent(format!("{SOFTENED} {said}"))
    );
    guards.extend(held(
        &[guard("refuses", Answer::Refuse, runs("fold", &[]))],
        false,
    ));
    let refused = "refuses forbids it. Do as refuses says.";
    assert_eq!(
        answer(&guards),
        hook::Answer::Refusal(format!("{said}\n\n{refused}"))
    );
}

#[test]
fn a_softened_guard_says_that_the_call_goes_through_only_where_it_would_refuse() {
    let call = || Example::runs("fold --wet").event();
    for (answer, before) in [
        (Answer::Refuse, format!("{SOFTENED} ")),
        (Answer::RefuseOnce, format!("{SOFTENED} ")),
        (Answer::Ask, format!("{SOFTENED_FROM_ASKING} ")),
        (Answer::Warn, String::new()),
    ] {
        let softened = held(&[guard("g", answer, runs("fold", &[]))], true);
        assert_eq!(
            judged(&softened, call()).answer(&Settled::default(), "f"),
            hook::Answer::ForAgent(format!("{before}g forbids it. Do as g says."))
        );
    }
}

#[test]
fn a_refusal_that_holds_once_says_so_and_needs_no_person_to_allow_it() {
    let state_dir = tempfile::tempdir().unwrap();
    let event = Example::runs("fold --wet").event();
    let once = guard("once", Answer::RefuseOnce, runs("fold", &[]));
    let guards = held(&[once], false);
    let judged = judged(&guards, event.clone());
    let settled = judged.settled(&event, state_dir.path(), crate::now());
    assert_eq!(settled, Settled::default());
    assert_eq!(
        judged.answer(&settled, "f"),
        hook::Answer::Refusal(format!("once forbids it. Do as once says. {PASSES_AGAIN}"))
    );
}

#[test]
fn a_second_look_is_told_how_much_of_the_limit_is_left() {
    let mut asks = guard("asks", Answer::Warn, runs("fold", &[]));
    asks.looks_again = Some(|_, _| Ok(None));
    let asks = held(&[asks], false);
    let event = Arc::new(Example::runs("fold").event());
    let look_again = |_: LooksAgain, asked: &Asked<'_>| {
        let left = asked.time_left().unwrap();
        assert!(left > Duration::ZERO && left <= LONG_ENOUGH, "{left:?}");
        std::thread::sleep(Duration::from_millis(2));
        assert!(asked.time_left().unwrap() < left);
        Ok(None)
    };
    let judged = Judging::all_at_once(&asks, &event, look_again, LONG_ENOUGH).judged();
    assert!(judged.has_nothing_to_log());
}

#[test]
fn a_guard_with_a_blank_no_example_or_a_wrong_one_is_named_with_what_to_correct() {
    let whole = guard("whole", Answer::Warn, runs("fold", &["--wet"]));
    assert_eq!(faults(std::slice::from_ref(&whole)), [""; 0]);
    let one_fault = |spoil: fn(&mut Guard)| {
        let mut spoiled = whole.clone();
        spoil(&mut spoiled);
        let found = faults(&[spoiled]);
        assert_eq!(found.len(), 1, "{found:?}");
        found[0].clone()
    };
    for (spoil, says) in [
        (
            (|guard| guard.name.clear()) as fn(&mut Guard),
            "has no name",
        ),
        (|guard| guard.advice.reason.clear(), "has no reason"),
        (
            |guard| guard.advice.instead = String::from(" "),
            "has no instead",
        ),
        (
            |guard| guard.examples.stopped.clear(),
            "no example in stopped",
        ),
        (
            |guard| guard.examples.let_through.clear(),
            "no example in let_through",
        ),
        (
            |guard| guard.examples.stopped.push(Example::runs("cut --wet")),
            "lets Runs(\"cut --wet\") through",
        ),
        (
            |guard| guard.examples.let_through.push(Example::runs("fold --wet")),
            "stops Runs(\"fold --wet\")",
        ),
        (
            |guard| {
                guard.stops = Pattern::Edits(vec![String::from("a[")]);
                guard.examples = Examples {
                    stopped: vec![Example::edits("a")],
                    let_through: vec![Example::runs("a")],
                };
            },
            "cannot read the glob \"a[\"",
        ),
    ] {
        let found = one_fault(spoil);
        assert!(found.contains(says), "{found:?} lacks {says:?}");
    }
    let twice = faults(&[whole.clone(), whole]);
    assert!(
        matches!(twice.as_slice(), [one] if one.contains("two guards are named")),
        "{twice:?}"
    );
}

#[test]
fn a_past_call_is_judged_by_its_words_and_not_by_what_is_on_the_disk_today() {
    let today = tempfile::tempdir().unwrap();
    let checkout = today.path().canonicalize().unwrap();
    std::fs::create_dir_all(checkout.join("made/.git/refs")).unwrap();
    std::os::unix::fs::symlink("elsewhere", checkout.join("made/linked")).unwrap();
    let at_the_time = |guard: &Guard, moment| {
        let event = Event {
            folder: checkout.clone(),
            moment: Moment::BeforeTool(moment),
            ..Example::runs("").event()
        };
        guard
            .on_a_past_call(&event, &CheckoutsThen::new([checkout.clone()], []))
            .unwrap()
    };
    let edits = |path: &str| App::ClaudeCode.call_that_edits(Path::new(path));
    let made = guard(
        "made",
        Answer::Warn,
        Pattern::Edits(vec![String::from("made/**")]),
    );
    assert_eq!(at_the_time(&made, edits("made/linked/a")), InThePast::Stops);
    assert_eq!(
        at_the_time(&made, edits("made/../a")),
        InThePast::LetsItThrough
    );
    let in_a_folder_gone_today = guard(
        "gone",
        Answer::Warn,
        Pattern::Where(|asked| {
            asked.ran_in_folders().iter().any(|found| {
                found.ran.program == "fold"
                    && found
                        .folder
                        .as_ref()
                        .is_some_and(|folder| folder.ends_with("gone"))
            })
        }),
    );
    let folds = App::ClaudeCode.call_that_runs("cd gone && fold");
    assert_eq!(
        at_the_time(&in_a_folder_gone_today, folds),
        InThePast::Stops
    );
}

#[test]
fn a_guard_that_looks_again_is_not_asked_to_about_a_past_call() {
    let looks = Guard {
        looks_again: Some(|_, _| panic!("it looked at today's state")),
        ..guard("looks", Answer::Refuse, runs("fold", &[]))
    };
    for (command, wanted) in [
        ("fold", InThePast::DependsOnTheStateThen),
        ("echo fold", InThePast::LetsItThrough),
    ] {
        let event = Example::runs(command).event();
        assert_eq!(
            looks
                .on_a_past_call(&event, &CheckoutsThen::default())
                .unwrap(),
            wanted
        );
    }
}

#[test]
fn a_past_edit_is_judged_in_the_checkout_of_then_or_counted_as_depending_on_it() {
    let made = guard(
        "made",
        Answer::Warn,
        Pattern::Edits(vec![String::from("made/**")]),
    );
    let checkouts = CheckoutsThen::new(
        ["/repo", "/repo/listed"].map(PathBuf::from),
        ["src/deep/made/a"].map(PathBuf::from),
    );
    for (folder, file, wanted) in [
        ("/repo", "made/a", InThePast::Stops),
        ("/repo", "src/deep/made/a", InThePast::LetsItThrough),
        ("/repo/src", "/repo/src/made/a", InThePast::LetsItThrough),
        ("/repo", "listed/made/a", InThePast::Stops),
        ("/repo", ".wf/work/unit-4-a1/made/a", InThePast::Stops),
        (
            "/repo",
            ".wf/work/unit-4-a1/src/made/a",
            InThePast::LetsItThrough,
        ),
        ("/repo", ".claude/worktrees/x/made/a", InThePast::Stops),
        (
            "/repo",
            "trees/x/made/a",
            InThePast::DependsOnWhichFoldersWereCheckouts,
        ),
        (
            "/repo/trees/x",
            "made/a",
            InThePast::DependsOnWhichFoldersWereCheckouts,
        ),
        ("/repo", "trees/x/a", InThePast::LetsItThrough),
        ("/beside", "made/a", InThePast::Stops),
        (
            "/repo",
            "/beside/made/a",
            InThePast::DependsOnWhichFoldersWereCheckouts,
        ),
    ] {
        let event = Event {
            folder: PathBuf::from(folder),
            ..Example::edits(file).event()
        };
        assert_eq!(
            made.on_a_past_call(&event, &checkouts).unwrap(),
            wanted,
            "{file} from {folder}"
        );
    }
}

#[test]
fn the_guard_on_allowing_is_right_about_its_own_examples_under_every_name_of_the_program() {
    for programs in [&["papers"][..], &["papers", "harness"]] {
        assert_eq!(faults(&[that_only_a_person_allows(programs)]), [""; 0]);
    }
    let guard = that_only_a_person_allows(&["papers", "harness"]);
    let by_its_binary = Example::runs("target/debug/harness guards allow k7qmx");
    assert!(guard.matches_example(&by_its_binary).unwrap());
}

fn told_after(guard: Guard, command: &str) -> Option<WhatRan> {
    let event = Example::runs(command).event();
    let Moment::BeforeTool(call) = event.moment else {
        panic!("an example is a call to come");
    };
    let event = Event {
        moment: Moment::AfterTool {
            call,
            ended: hook::Ended::Answered(serde_json::Value::Null),
        },
        ..event
    };
    let answer_by = os::call_began() + LONG_ENOUGH;
    let spoken = guard
        .finds_what_ran(&event, &Scripts::default(), answer_by, |_, _| Ok(None))
        .unwrap()?;
    Some(WhatRan {
        happened: spoken.found.advice.reason,
        undo: spoken.undo.unwrap(),
        next_time: spoken.found.advice.instead,
    })
}

#[test]
fn a_call_that_ran_is_judged_without_the_look_at_the_state_before_it() {
    let looks = Guard {
        looks_again: Some(|_, _| panic!("it looked for the state before the call")),
        ..guard("looks", Answer::Refuse, runs("fold", &[]))
    };
    let told = told_after(looks.clone(), "fold").unwrap();
    assert!(
        told.happened
            .starts_with("This may be what the guard looks"),
        "{told:?}"
    );
    assert_eq!(told.undo, UNDO_WHAT_CAN_BE);
    assert_eq!(told_after(looks, "echo fold"), None);
}

#[test]
fn a_guard_that_speaks_of_a_call_to_come_after_it_ran_is_at_fault() {
    let after = |happened: &str| {
        let mut one = guard("folds", Answer::Refuse, runs("fold", &[]));
        one.examples = Examples {
            stopped: vec![Example::runs("fold")],
            let_through: vec![Example::runs("ls")],
        };
        one.after_the_call = Some(AfterTheCall::Tells(WhatRan {
            happened: happened.to_owned(),
            undo: String::from("Unfold it."),
            next_time: String::from("Roll it."),
        }));
        faults(&[one])
    };
    assert_eq!(after("This may have torn the paper."), [""; 0]);
    let wrong = after("This would tear the paper.");
    assert!(
        wrong.len() == 1 && wrong[0].contains("say what it did or may have done"),
        "{wrong:?}"
    );
}

#[test]
fn a_question_is_a_refusal_where_nobody_can_be_asked_and_beside_a_guard_that_refuses() {
    let guards = |answers: &[(&str, Answer)]| {
        let guards: Vec<Guard> = answers
            .iter()
            .map(|(name, answer)| guard(name, *answer, runs("fold", &[])))
            .collect();
        held(&guards, false)
    };
    let event = Arc::new(Example::runs("fold --wet").event());
    let answers = |guards: &[InForce], can_be_asked: bool| {
        let judged = Judging::all_at_once(guards, &event, never_looks, LONG_ENOUGH)
            .where_a_person_can_be_asked(can_be_asked)
            .judged();
        let settled = Settled::default();
        [
            judged.answer(&settled, "f"),
            judged.warnings_beside_a_question(&settled),
        ]
    };
    let says = |names: &[&str]| {
        let words = names
            .iter()
            .map(|name| format!("{name} forbids it. Do as {name} says."));
        words.collect::<Vec<_>>().join("\n\n")
    };
    let asks = guards(&[("asks", Answer::Ask), ("warns", Answer::Warn)]);
    assert_eq!(
        answers(&asks, true),
        [
            hook::Answer::Ask(says(&["asks"])),
            hook::Answer::ForAgent(says(&["warns"]))
        ]
    );
    assert_eq!(
        answers(&asks, false),
        [
            hook::Answer::Refusal(says(&["asks", "warns"])),
            hook::Answer::Nothing
        ]
    );
    let refuses = guards(&[("asks", Answer::Ask), ("refuses", Answer::Refuse)]);
    assert_eq!(
        answers(&refuses, true),
        [
            hook::Answer::Refusal(says(&["asks", "refuses"])),
            hook::Answer::Nothing
        ]
    );
}
