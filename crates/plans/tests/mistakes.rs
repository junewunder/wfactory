#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use plans::{DoneWhen, Judged, Plan, Said};
use wf::{EachPackage, MustRunTests, OperatorCheck, RunCheck, SignedDuration};

const GOAL: &str = "goal = \"The lamp can be dimmed\"\n";

fn checks() -> Vec<OperatorCheck> {
    let on_each = |check: OperatorCheck| check.for_each_package(EachPackage::of_cargo()).unwrap();
    vec![
        check(&["suite"]),
        on_each(check(&["tests", "{package}"])),
        on_each(check(&["lints", "{directory}"])),
    ]
}

fn check(command: &[&str]) -> OperatorCheck {
    OperatorCheck::from(RunCheck {
        name: command[0].to_owned(),
        command: command.iter().map(|word| (*word).to_owned()).collect(),
        time_limit: SignedDuration::from_mins(1),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        keyed: None,
        red_at_base: None,
        must_run_tests: MustRunTests::OnATarget,
    })
}

fn mistakes(text: &str) -> Vec<String> {
    Plan::read(text, &checks())
        .expect_err(text)
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn mistake_of_a_step(keys: &str) -> String {
    let found = mistakes(&format!("{GOAL}[[step]]\ntitle = \"Dim it\"\n{keys}\n"));
    assert_eq!(found.len(), 1, "{found:?}");
    found[0].clone()
}

#[test]
fn a_plan_is_read_with_each_way_to_tell_that_a_step_is_done() {
    let plan = Plan::read(
        &format!(
            "{GOAL}
[[step]]
title = \"a\"
done_when = {{ check = \"suite\" }}
[[step]]
title = \"b\"
needs = [\"a\"]
done_when = {{ closed = 12 }}
[[step]]
title = \"c\"
done_when = {{ merged = 13 }}
[[step]]
title = \"d\"
needs = [\"c\", \"a\"]
done_when = {{ path = \"src/lamp/\" }}
[[step]]
title = \"e\"
by_hand = {{}}
[[step]]
title = \"f\"
by_hand = {{ who = \"ada\", when = 2026-01-31 }}
[[step]]
title = \"g\"
by_hand = {{ who = \"ada\", when = \"2026-01-31\" }}
"
        ),
        &checks(),
    )
    .unwrap();
    assert_eq!(plan.goal, "The lamp can be dimmed");
    let said = Judged::ByHand(Some(Said {
        who: String::from("ada"),
        when: "2026-01-31".parse().unwrap(),
    }));
    let judged: Vec<&Judged> = plan.steps.iter().map(|step| &step.judged).collect();
    assert_eq!(
        judged,
        [
            &Judged::By(DoneWhen::Check(String::from("suite"))),
            &Judged::By(DoneWhen::Closed(12)),
            &Judged::By(DoneWhen::Merged(13)),
            &Judged::By(DoneWhen::Path(String::from("src/lamp"))),
            &Judged::ByHand(None),
            &said,
            &said,
        ]
    );
    let needs: Vec<&[usize]> = plan.steps.iter().map(|step| &step.needs[..]).collect();
    assert_eq!(needs, [&[][..], &[0], &[], &[2, 0], &[], &[], &[]]);
}

#[test]
fn a_step_that_nothing_judges_is_refused_with_both_ways_to_judge_it() {
    let said = mistake_of_a_step("");
    assert!(
        said.starts_with(
            "step 1, \"Dim it\": nothing says when it is done: it has neither done_when nor by_hand. Fix: write done_when = "
        ) && said.contains("by_hand = {}"),
        "{said}"
    );
}

#[test]
fn a_tick_in_any_form_is_refused() {
    for tick in ["done = true", "state = \"done\"", "ticked = 2026-01-31"] {
        let said = mistake_of_a_step(&format!("{tick}\ndone_when = {{ closed = 1 }}"));
        assert!(
            said.contains("which nothing reads") && said.contains("never written down"),
            "{said}"
        );
    }
    for tick in [
        "done_when = { closed = 1, done = true }",
        "done_when = { done = true }",
        "done_when = true",
    ] {
        let said = mistake_of_a_step(tick);
        assert!(said.contains("is not one thing to look up"), "{said}");
    }
}

#[test]
fn each_mistake_in_a_step_is_named_with_its_fix() {
    for (keys, what, fix) in [
        (
            "done_when = { check = \"sweet\" }",
            "this factory offers no check named \"sweet\"",
            "name one of suite,",
        ),
        (
            "done_when = { closed = \"#12\" }",
            "its closed is not the number",
            "write done_when = { closed = 12 }",
        ),
        (
            "done_when = { merged = 0 }",
            "its merged is not the number",
            "{ merged = 12 }",
        ),
        (
            "done_when = { path = \"../lamp\" }",
            "is not one inside the repository",
            "from the repository's top",
        ),
        (
            "done_when = { path = \"./lamp\" }",
            "is not one inside the repository",
            "no leading / or ./",
        ),
        (
            "done_when = { path = \"/\" }",
            "is not one inside the repository",
            "src/lamp.rs",
        ),
        (
            "done_when = { closed = 1 }\nby_hand = {}",
            "it has both done_when and by_hand",
            "keep done_when",
        ),
        (
            "by_hand = { who = \"ada\" }",
            "does not say when it was judged",
            "when = 2026-01-31",
        ),
        (
            "by_hand = { when = 2026-01-31 }",
            "does not say who judged it",
            "who = \"NAME\"",
        ),
        (
            "by_hand = { who = \"ada\", when = \"last week\" }",
            "a when that is not a date",
            "when = 2026-01-31",
        ),
        (
            "by_hand = true",
            "does not say who judged it and when",
            "by_hand = {}",
        ),
        (
            "needs = [\"Build it\"]\nby_hand = {}",
            "no step has that title",
            "exactly as it stands there",
        ),
        (
            "needs = [\"Dim it\"]\nby_hand = {}",
            "it needs itself",
            "take its own title out",
        ),
        (
            "needs = \"Dim it\"\nby_hand = {}",
            "its needs is not a list of titles",
            "write needs = [",
        ),
    ] {
        let said = mistake_of_a_step(keys);
        let (told, told_fix) = said.split_once(". Fix: ").unwrap();
        assert!(told.contains(what), "{keys}: {said}");
        assert!(told_fix.contains(fix), "{keys}: {said}");
    }
}

#[test]
fn a_check_for_each_package_is_named_with_a_package_and_not_with_its_place() {
    let named = |name: &str| format!("done_when = {{ check = \"{name}\" }}");
    let of_tests = "write tests:{package} with a package's name in place of {package}";
    let of_lints = "write lints:{directory} with a package's directory in place of {directory}";
    for (name, fix) in [
        ("tests:", of_tests),
        ("tests: ", of_tests),
        ("tests:{package}", of_tests),
        ("lints:{directory}", of_lints),
    ] {
        assert_eq!(
            mistake_of_a_step(&named(name)),
            format!("step 1, \"Dim it\": its check {name:?} names no package. Fix: {fix}")
        );
    }
    let said = mistake_of_a_step(&named("tests"));
    assert!(
        said.contains(
            "name one of suite, tests:{package} with a package's name in place of {package}, "
        ),
        "{said}"
    );
    let step = format!("{GOAL}[[step]]\ntitle = \"a\"\n{}", named("tests:dimmer"));
    let plan = Plan::read(&step, &checks()).unwrap();
    assert_eq!(
        plan.steps[0].judged,
        Judged::By(DoneWhen::Check(String::from("tests:dimmer")))
    );
}

#[test]
fn every_mistake_of_a_file_is_named_at_once() {
    let said = mistakes(
        "[[step]]\ntitle = \"a\"\nneeds = [\"b\"]\n[[step]]\ntitle = \"b\"\nby_hand = {}\n[[step]]\ntitle = \"b\"\nby_hand = {}\n[[step]]\nby_hand = {}\n",
    );
    let starts = [
        "the file: it has no goal. Fix: ",
        "step 1, \"a\": it needs \"b\", which comes after it as step 2. Fix: ",
        "step 1, \"a\": nothing says when it is done",
        "step 3, \"b\": step 2 has the same title. Fix: ",
        "step 4: it has no title. Fix: ",
    ];
    assert_eq!(said.len(), starts.len(), "{said:?}");
    for (said, start) in said.iter().zip(starts) {
        assert!(said.starts_with(start), "{said}");
    }
    assert!(mistakes("goal = ")[0].contains("it is not TOML"));
    assert!(mistakes(GOAL)[0].contains("it has no steps"));
}
