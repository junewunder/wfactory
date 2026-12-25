#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use support::chooses_tests::{Factory, LEFT_OUT};
use support::{EDITED, succeeds};

const QUICK: &str = "xtask quick";
const QUIET: &str = "xtask test -p greets --test quiet";
const LOUD: &str = "xtask test -p greets --test loud";
const NOTE: &str = "It clashes with the lamp. Write HELLO.";
const CHECK_SAID: &str = "### The check wf/stack-lander failed";
const NOTE_SAID: &str = "### Whoever oversees the run says";

fn handed_over() -> Factory {
    let factory = Factory::whose_sessions(&format!(
        r#"if grep -q 'What the pull request needs' "$WF_PROMPT_FILE"; then
  echo "HELLO $(wc -c < {EDITED})" > {EDITED}
else
  echo hello > {EDITED}
fi
chooses '{{"targets":["-p greets --test quiet"],"why":"the greeting is quiet"}}'"#
    ));
    factory.works();
    assert_eq!(factory.checks(), [QUICK, QUIET]);
    factory
}

fn notes(factory: &Factory, options: &[&str]) -> String {
    let said = factory
        .runs(&[&["repair-note", "1", NOTE], options].concat())
        .output()
        .unwrap();
    assert!(said.status.success(), "{said:?}");
    String::from_utf8(said.stdout).unwrap()
}

fn repairs(factory: &Factory) -> (Vec<String>, String) {
    std::fs::remove_file(factory.github.world.at("calls")).unwrap();
    succeeds(factory.runs(&["schedule", "run", "probes"]));
    factory.works();
    (
        factory.checks(),
        factory.prompts_of("work").last().unwrap().clone(),
    )
}

#[test]
fn a_note_before_or_after_the_check_fails_is_read_beside_it_and_the_same_tests_run_again() {
    for before in [true, false] {
        let factory = handed_over();
        let fails = || succeeds(factory.runs(&["stack-lander", "--once"]));
        let said = if before {
            let said = notes(&factory, &[]);
            fails();
            said
        } else {
            fails();
            notes(&factory, &[])
        };
        assert_eq!(said.contains("waits for its next repair"), before, "{said}");
        assert!(said.contains("it was never sent back"), "{said}");
        let (checks, prompt) = repairs(&factory);
        for shown in [CHECK_SAID, LEFT_OUT, NOTE_SAID, NOTE] {
            assert_eq!(
                prompt.matches(shown).count(),
                1,
                "{before}: {shown}: {prompt}"
            );
        }
        assert_eq!(checks, [QUICK, QUIET, LOUD], "{before}");
    }
}

#[test]
fn a_change_nothing_refused_is_sent_back_with_a_reason_that_later_repairs_do_not_get_again() {
    let factory = handed_over();
    let said = notes(&factory, &["--send-back"]);
    assert!(said.contains("It is sent back now"), "{said}");
    let (checks, prompt) = repairs(&factory);
    assert!(
        prompt.contains(NOTE_SAID) && prompt.contains(NOTE),
        "{prompt}"
    );
    assert!(
        !prompt.contains(CHECK_SAID) && !prompt.contains("The stack lander merged"),
        "no check failed: {prompt}"
    );
    assert_eq!(
        checks,
        [QUICK, QUIET],
        "nothing failed, so nothing runs again"
    );

    let again = "Now say it twice.";
    let said = factory
        .runs(&["repair-note", "1", again, "--send-back"])
        .output()
        .unwrap();
    let said = String::from_utf8(said.stdout).unwrap();
    assert!(said.contains("it was sent back once"), "{said}");
    let (_, prompt) = repairs(&factory);
    assert!(prompt.contains(again) && !prompt.contains(NOTE), "{prompt}");
}

#[test]
fn a_note_is_refused_where_no_lane_would_read_it() {
    let factory = handed_over();
    let refused = |text: &str| {
        let said = factory.runs(&["repair-note", "1", text]).output().unwrap();
        assert!(!said.status.success(), "{said:?}");
        String::from_utf8(said.stderr).unwrap()
    };
    assert!(refused(" ").contains("the note is empty"));
    std::fs::write(factory.github.world.at("gh/pr/1/branch"), "chat/notes").unwrap();
    assert!(refused(NOTE).contains("is no unit's"));
    std::fs::write(factory.github.world.at("gh/pr/1/state"), "CLOSED").unwrap();
    assert!(refused(NOTE).contains("it is closed"));
}

#[test]
fn a_note_another_account_wrote_reaches_no_session() {
    let factory = handed_over();
    let said = notes(&factory, &[]);
    let (_, after) = said.split_once("#issuecomment-").unwrap();
    let comment = after.lines().next().unwrap();
    let written = factory.github.world.at("gh/written");
    std::fs::create_dir_all(&written).unwrap();
    std::fs::write(
        written.join(format!("IC_wf_{comment}")),
        r#""author":{"login":"stranger","__typename":"User"},"editor":null,"lastEditedAt":null"#,
    )
    .unwrap();
    succeeds(factory.runs(&["stack-lander", "--once"]));
    let (_, prompt) = repairs(&factory);
    assert!(
        prompt.contains(CHECK_SAID) && !prompt.contains(NOTE),
        "{prompt}"
    );
}
