use std::path::Path;
use std::process::Command;
use std::time::Duration;

use test_factory::{Answer, Session, UnitState, rehearse, rehearse_with};
use wf::{Ask, Cx, Factory, IssueQueue, Outcome, Run, Said, SignedDuration, Stop, Unit, Workspace};

const KIND: &str = "note";
const LABEL: &str = "ready";
const COMMAND: &str = "count-to-ten";

fn run(name: &str, command: &str) -> Run {
    Run {
        name: name.to_owned(),
        command: command.split(' ').map(String::from).collect(),
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
    }
}

fn asks_once(cx: &mut Cx<'_>, workspace: &Workspace, prompt: &str) -> Result<Outcome, Stop> {
    let ask = Ask {
        prompt: prompt.to_owned(),
        time_limit: SignedDuration::from_mins(5),
        memory_max: None,
        memory_needed: None,
        slots: Vec::new(),
        may_run: Vec::new(),
        may_start: Vec::new(),
        may_prove: Vec::new(),
        read_first: Vec::new(),
        worker: None,
        continues: None,
        silent_after: None,
        asks_once_for: Vec::new(),
    };
    Ok(match cx.session(workspace, &ask)? {
        Said::Done { report, .. } => Outcome::finished(report),
        other => Outcome::Cant {
            why: other.name().to_owned(),
        },
    })
}

fn asks(cx: &mut Cx<'_>, unit: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    asks_once(cx, &workspace, &unit.body)
}

fn runs_until_it_passes(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    let mut runs = 1;
    while !cx.run(&workspace, run("count", COMMAND))?.succeeded() {
        runs += 1;
    }
    Ok(Outcome::finished(format!("passed at run {runs}")))
}

fn stays_in_a_step(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    let workspace = cx.workspace()?;
    cx.observe(&workspace, "a slow look", |_| {
        std::thread::sleep(Duration::from_secs(20));
        Ok::<_, Stop>(())
    })?;
    Ok(Outcome::finished(String::new()))
}

fn calls_the_service_manager(cx: &mut Cx<'_>, _: &Unit) -> Result<Outcome, Stop> {
    cx.workspace()?;
    Ok(match Command::new("systemctl").arg("--version").output() {
        Ok(_) => Outcome::finished("reached it"),
        Err(error) => Outcome::Cant {
            why: format!("systemctl: {:?}", error.kind()),
        },
    })
}

fn with(program: wf::Program) -> Factory {
    Factory::new("notes").program(KIND, program)
}

#[test]
fn a_rehearsal_passes_the_declared_default_or_its_own_environment_to_the_program() {
    const SHOW_TITLE: wf::Personal<bool> = wf::Personal {
        name: "show_title",
        default: false,
        help: "Show the note's title.",
    };
    let factory = || {
        let config = Path::new(&std::env::var_os("HOME").unwrap()).join(".config/wf");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("personal.toml"), "[broken").unwrap();
        with(|cx, unit| {
            let title = if cx.personal(SHOW_TITLE)? {
                unit.title.as_str()
            } else {
                "untitled"
            };
            Ok(Outcome::finished(format!("note is {title}")))
        })
        .personal(SHOW_TITLE)
    };
    let check = |world: &mut test_factory::World, expected: &str| {
        let unit = world.add_unit(KIND, "visible", "");
        world.run_lanes();
        let settled = world.settled().join("\n");
        assert_eq!(world.state_of(unit), UnitState::Done, "{settled}");
        assert!(settled.contains(expected), "{settled}");
    };
    rehearse(factory, |world| check(world, "note is untitled"));
    rehearse_with(&[("WF_PERSONAL_SHOW_TITLE", "true")], factory, |world| {
        check(world, "note is visible");
    });
}

fn takes_issues() -> Factory {
    with(asks).issue_lane(
        "issues",
        IssueQueue {
            repository: |_| Ok(String::from("o/r")),
            label: LABEL,
            kind: KIND,
            prerequisites: None,
            holds: None,
        },
    )
}

#[test]
fn a_program_reaches_git_and_the_stand_in_for_github_and_no_other_program() {
    rehearse(
        || with(calls_the_service_manager),
        |world| {
            let path = std::env::var("PATH").unwrap();
            let programs = std::fs::read_dir(Path::new(&path)).unwrap();
            let mut programs: Vec<_> = programs.map(|found| found.unwrap().file_name()).collect();
            programs.sort();
            assert_eq!(programs, ["gh", "git"]);
            for name in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS", "GH_TOKEN"] {
                assert_eq!(std::env::var_os(name), None, "{name}");
            }
            let unit = world.add_unit(KIND, "Call it", "");
            world.run_lanes();
            assert_eq!(world.state_of(unit), UnitState::Stuck);
            let settled = world.settled().join("\n");
            assert!(settled.contains("systemctl: NotFound"), "{settled}");
        },
    );
}

#[test]
#[should_panic(expected = "it was on unit 1 at attempt 1, step 202: run \"count\"")]
fn a_program_that_runs_the_same_command_for_ever_fails_with_the_step_it_was_on() {
    rehearse(
        || with(runs_until_it_passes),
        |world| {
            world.add_unit(KIND, "Count", "");
            world.check("count", [Answer::fails("nine")]);
            world.run_lanes();
        },
    );
}

#[test]
#[should_panic(expected = "it was on unit 1 at attempt 1, step 2: observe")]
fn a_program_that_never_leaves_a_step_fails_with_that_step() {
    rehearse(
        || with(stays_in_a_step),
        |world| {
            world.add_unit(KIND, "Look", "");
            world.patience(Duration::from_secs(1));
            world.run_lanes();
        },
    );
}

#[test]
#[should_panic(expected = "none is planned: say what it does with world.session(...)")]
fn a_session_nobody_planned_fails_with_what_it_was_told() {
    rehearse(
        || with(asks),
        |world| {
            world.add_unit(KIND, "Ask", "Say hello.");
            world.run_lanes();
        },
    );
}

#[test]
#[should_panic(expected = "say how it ends with world.check(\"count\", ...)")]
fn a_command_nobody_answers_for_is_named() {
    rehearse(
        || with(runs_until_it_passes),
        |world| {
            world.add_unit(KIND, "Count", "");
            world.run_lanes();
        },
    );
}

#[test]
#[should_panic(expected = "no program works units of kind \"nte\": the factory's kinds are note")]
fn a_unit_of_a_kind_no_program_works_is_refused() {
    rehearse(
        || with(asks),
        |world| {
            world.add_unit("nte", "Ask", "");
        },
    );
}

#[test]
fn a_command_run_again_in_one_attempt_gets_its_next_answer() {
    rehearse(
        || with(runs_until_it_passes),
        |world| {
            world.add_unit(KIND, "Count", "");
            let fails = || Answer::fails("nine");
            world.check(COMMAND, [fails(), fails(), Answer::passes()]);
            world.run_lanes();
            let settled = world.settled();
            assert_eq!(settled.len(), 1, "{settled:?}");
            assert!(settled[0].contains("passed at run 3"), "{settled:?}");
        },
    );
}

#[test]
fn an_issue_under_the_lanes_label_becomes_a_unit_and_one_under_another_does_not() {
    rehearse_with(&[("NOTES_GREETING", "hi")], takes_issues, |world| {
        assert_eq!(std::env::var("NOTES_GREETING").unwrap(), "hi");
        let other = world.add_issue("Later", "Not yet.", &["someday"]);
        let issue = world.add_issue("Greet \"all\"", "Say hello.", &[LABEL]);
        world.session(Session::new().done("said it"));
        world.run_lanes();
        let unit = world.unit_of_issue(issue).unwrap();
        assert_eq!(world.state_of(unit), UnitState::Done);
        assert_eq!(world.unit(unit).title, "Greet \"all\"");
        assert!(world.told(unit)[0].starts_with("Say hello."));
        assert_eq!(world.unit_of_issue(other), None);
        assert_eq!(world.github().called("pr create"), 1);
    });
}

#[test]
fn a_normal_build_of_a_factory_does_not_contain_this_crate() {
    let contains = |edges: &str| {
        let tree = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
            .args(["tree", "--offline", "--locked", "--prefix", "none"])
            .args(["-p", "two-trackers", "-e", edges])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        assert!(tree.status.success(), "{tree:?}");
        String::from_utf8(tree.stdout)
            .unwrap()
            .contains(env!("CARGO_PKG_NAME"))
    };
    assert!(contains("normal,dev"));
    assert!(!contains("normal,build"));
}
