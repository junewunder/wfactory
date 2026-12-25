#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use support::chooses_tests::{CLASHES_WITH_HELLO, DOES_NOT_COMPILE, Factory, LEFT_OUT};
use support::{EDITED, succeeds};

const QUICK: &str = "xtask quick";
const QUIET: &str = "xtask test -p greets --test quiet";
const LOUD: &str = "xtask test -p greets --test loud";
const NOTE: &str = "crates/wf/changes/0001-lamp.txt";
const MENDED: &str = "mended.txt";

fn note(lamp: &str) -> String {
    format!("What changed: the lamp is {lamp}.\n\nWhat to do: look.\n")
}

fn always_chooses_quiet(greets: &str) -> Factory {
    let factory = Factory::whose_tests_and_sessions(
        &format!(
            r#"*"--test quiet") exit 0 ;;
  *) if [ -f {MENDED} ]; then exit 0; fi ;;"#
        ),
        &format!(
            r#"{greets}
if [ ! -f {NOTE} ]; then
  mkdir -p "$(dirname {NOTE})"
  printf '{note}' > {NOTE}
fi
chooses '{{"targets":["-p greets --test quiet"],"why":"the greeting is quiet"}}'"#,
            note = note("green").replace('\n', "\\n"),
        ),
    );
    factory.works();
    assert_eq!(factory.checks(), [QUICK, QUIET]);
    factory
}

fn fails_the_merge_check_and_then_main_gets(factory: &Factory, files: &[(&str, &str)]) {
    succeeds(factory.runs(&["stack-lander", "--once"]));
    main_gets(factory, files);
}

fn main_gets(factory: &Factory, files: &[(&str, &str)]) {
    factory.github.lands_on_main(files);
    std::fs::remove_file(factory.github.world.at("calls")).unwrap();
    succeeds(factory.runs(&["schedule", "run", "probes"]));
    factory.works();
}

#[test]
fn what_failed_the_merge_check_runs_again_once_main_is_merged_in_and_needs_no_session_if_it_passes()
{
    let factory = always_chooses_quiet(&format!("echo hello > {EDITED}"));
    fails_the_merge_check_and_then_main_gets(&factory, &[(MENDED, "")]);
    assert_eq!(factory.checks(), [QUICK, QUIET, LOUD]);
    assert_eq!(factory.prompts_of("work").len(), 1);
    assert!(
        factory.github.steps().contains(&"status"),
        "it is handed over again"
    );
    assert_eq!(runs_again(&factory), ["failed_tests"]);
}

fn runs_again(factory: &Factory) -> Vec<String> {
    factory
        .logged("handover.runs_again")
        .iter()
        .map(|event| event["runs"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_change_that_does_not_compile_with_main_is_handed_over_again_with_no_full_check() {
    let factory = always_chooses_quiet(&format!(
        r#"if grep -q 'What the pull request needs' "$WF_PROMPT_FILE"; then
  echo HELLO > {EDITED}
else
  echo hello > {EDITED}
fi"#
    ));
    factory.github.lands_on_main(&[(CLASHES_WITH_HELLO, "")]);
    factory.merge_check();
    std::fs::remove_file(factory.github.world.at("calls")).unwrap();
    factory.works();
    assert_eq!(
        factory.checks(),
        [QUICK, QUICK, QUIET],
        "once with main alone, and once with the fix"
    );
    let prompts = factory.prompts_of("work");
    assert!(
        prompts.len() == 2 && prompts[1].contains(DOES_NOT_COMPILE),
        "{prompts:?}"
    );
    assert!(
        factory.github.steps().contains(&"status"),
        "it is handed over again"
    );
    assert_eq!(runs_again(&factory), ["quick_check", "quick_check"]);
}

#[test]
fn a_session_is_shown_what_failed_the_merge_check_when_it_still_fails_with_main_merged_in() {
    let conflicting = note("red");
    for with_it in [(NOTE, conflicting.as_str()), ("another.txt", "x")] {
        let factory = always_chooses_quiet(&format!(
            r#"if grep -q 'What the pull request needs' "$WF_PROMPT_FILE"; then
  echo HELLO > {EDITED}
else
  echo hello > {EDITED}
fi"#
        ));
        fails_the_merge_check_and_then_main_gets(&factory, &[with_it]);
        assert_eq!(
            factory.checks(),
            [QUICK, QUIET, LOUD, QUICK, QUIET, LOUD],
            "{with_it:?}: once with main alone, and once with the fix, whose session left it out again"
        );
        let prompts = factory.prompts_of("work");
        assert_eq!(prompts.len(), 2, "{with_it:?}");
        for shown in [LEFT_OUT, "The stack lander merged", "fails the check"] {
            assert!(
                prompts[1].contains(shown),
                "{with_it:?}: {shown} is missing from {}",
                prompts[1]
            );
        }
    }
}

#[test]
fn a_conflict_session_is_shown_the_failed_merge_check_too_until_it_passes_and_later_ones_are_not() {
    let factory = always_chooses_quiet(&format!(
        r#"if grep -q 'no later head has passed' "$WF_PROMPT_FILE"; then
  echo HELLO > {EDITED}
else
  echo hello > {EDITED}
fi"#
    ));
    fails_the_merge_check_and_then_main_gets(&factory, &[(EDITED, "hi\n")]);
    let prompts = factory.prompts_of("work");
    let [_, conflict, again] = &prompts[..] else {
        panic!("one session for the conflict and one for the test: {prompts:?}");
    };
    assert!(
        conflict.contains("hold conflict markers") && conflict.contains(LEFT_OUT),
        "{conflict}"
    );
    assert!(
        !again.contains("hold conflict markers") && again.contains("The stack lander merged"),
        "{again}"
    );
    assert_eq!(
        factory.checks(),
        [QUICK, QUIET, LOUD, QUICK, QUIET, LOUD],
        "whatever the sessions chose"
    );

    main_gets(&factory, &[(EDITED, "hey\n")]);
    assert_eq!(
        factory.checks(),
        [QUICK, QUIET],
        "a head passed what failed, so a pull request that only conflicts runs no test more"
    );
    let prompts = factory.prompts_of("work");
    let [_, _, _, only_conflicts] = &prompts[..] else {
        panic!("one session for the second conflict: {prompts:?}");
    };
    assert!(
        only_conflicts.contains("hold conflict markers")
            && !only_conflicts.contains("### The check"),
        "{only_conflicts}"
    );
}
