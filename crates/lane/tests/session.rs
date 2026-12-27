#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "support/signing.rs"]
mod signing;
mod support;

use jiff::SignedDuration;
use lane::{Clock, Cx, Said, SessionRef, Submitted};
use os::{How, Observed};
use support::{Harness, SessionPlan, ask, ended, exited, starts_of};
use test_services::AnotherLooksFirst;

fn said(plan: SessionPlan) -> (Said, Harness) {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(plan);
    harness.os.on_stop(|_| Some(Observed::Absent));
    let said = {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.poll = SignedDuration::from_mins(1);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        let mut asked = ask("fix it");
        asked.time_limit = SignedDuration::from_mins(5);
        cx.session(&workspace, &asked).unwrap()
    };
    (said, harness)
}

fn session_of_the_first_step() -> SessionRef {
    let effect: i64 = 2;
    serde_json::from_value(serde_json::json!({
        "id": lane::fresh_session_id(uuid::Uuid::from_u128(support::STORE_ID), effect)
    }))
    .unwrap()
}

#[test]
fn each_submitted_outcome_is_said_with_its_report() {
    let cases = [
        (
            Submitted::Cant,
            "no such API",
            Said::Cant {
                why: String::from("no such API"),
                session: session_of_the_first_step(),
            },
        ),
        (
            Submitted::Needs,
            "which locale?",
            Said::Needs {
                question: String::from("which locale?"),
                asked: vec![tracker::QuestionId(1)],
                session: session_of_the_first_step(),
            },
        ),
        (
            Submitted::HandsBack,
            "the network is down",
            Said::HandsBack {
                why: String::from("the network is down"),
                session: session_of_the_first_step(),
            },
        ),
    ];
    for (outcome, report, expected) in cases {
        let (said, harness) = said(SessionPlan::says(outcome, report));
        assert_eq!(said, expected);
        assert_eq!(
            support::git(
                &harness.root,
                &[
                    "rev-list",
                    "--count",
                    &format!("origin/main..{}", harness.branch(1))
                ]
            ),
            "0"
        );
    }
}

#[test]
fn a_second_submit_replaces_the_first() {
    let (said, _) = said(SessionPlan {
        greeting: None,
        submits: vec![
            (Submitted::Needs, String::from("first thought")),
            (Submitted::HandsBack, String::from("second thought")),
        ],
        then: vec![exited(0)],
        ..SessionPlan::default()
    });
    assert_eq!(
        said,
        Said::HandsBack {
            why: String::from("second thought"),
            session: session_of_the_first_step(),
        }
    );
}

#[test]
fn a_session_that_exits_0_without_submitting_is_silent() {
    let (said, _) = said(SessionPlan::ends(vec![exited(0)]));
    assert_eq!(said, Said::Silent);
}

#[test]
fn a_session_that_ends_any_other_way_without_submitting_is_lost_and_says_how() {
    let cases = [
        (vec![ended(How::Signaled { signal: 9 })], "signal 9"),
        (vec![ended(How::OutOfMemory)], "out of memory"),
        (vec![exited(3)], "exit code 3"),
        (
            vec![
                Observed::Running {
                    pid: 4,
                    memory_in_use: None,
                },
                Observed::Absent,
            ],
            "lost: vanished",
        ),
    ];
    for (then, how) in cases {
        let (said, _) = said(SessionPlan::ends(then));
        assert_eq!(
            said,
            Said::Lost {
                how: String::from(how)
            }
        );
    }
}

#[test]
fn a_session_past_its_time_limit_is_stopped_once_and_lost() {
    let (said, harness) = said(SessionPlan::ends(vec![Observed::Running {
        pid: 4,
        memory_in_use: None,
    }]));
    assert_eq!(
        said,
        Said::Lost {
            how: String::from("ran past its limit of 5m")
        }
    );
    let session = &starts_of(&harness, "claude")[0];
    assert_eq!(harness.os.stops(), vec![session.name.clone()]);
    let note: String = harness
        .sql()
        .query_row(
            "SELECT note FROM transition WHERE machine = 'job' AND event = 'stop'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(note, "ran past its limit of 5m");
}

#[test]
fn a_done_session_with_nothing_to_commit_offers_the_branch_as_it_was() {
    let (said, harness) = said(SessionPlan::says(Submitted::Done, "nothing to change"));
    let Said::Done {
        candidate, report, ..
    } = said
    else {
        panic!("not done");
    };
    assert_eq!(report, "nothing to change");
    assert_eq!(
        candidate.commit(),
        support::git(&harness.root, &["rev-parse", "origin/main"])
    );
}

fn started_with_tools(worker: &dyn lane::Worker) -> (os::JobSpec, String) {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan::says(Submitted::Cant, "no"));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, worker);
    setup.settings.tools_command = Some(vec![String::from("toy"), String::from("mcp")]);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    cx.session(&workspace, &ask("fix it")).unwrap();
    let spec = harness.os.starts()[0].clone();
    let prompt =
        std::fs::read_to_string(harness.state_dir.join("prompts").join("t1.a1.s1.txt")).unwrap();
    (spec, prompt)
}

fn launched_with_tools(worker: &dyn lane::Worker) -> (Vec<String>, String) {
    let (spec, prompt) = started_with_tools(worker);
    (spec.command, prompt)
}

#[test]
fn a_session_with_the_tools_server_gets_wfs_own_variables_and_none_for_claude_code() {
    let (spec, _) = started_with_tools(&lane::ClaudeCode::new("haiku"));
    let names: Vec<&str> = spec.env.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "PATH",
            "WF_ATTEMPT",
            "WF_EFFECT",
            "WF_PROMPT_FILE",
            "WF_STATE_DIR",
            "WF_SUBMIT",
            "WF_UNIT"
        ],
        "Set how the harness's tools load in its entry in mcp_config: a variable changes the tools of every server"
    );
}

#[test]
fn a_worker_that_speaks_mcp_gets_the_tools_server_and_a_prompt_that_names_the_submit_tool() {
    let (command, prompt) = launched_with_tools(&lane::ClaudeCode::new("haiku"));
    assert!(
        command.iter().any(|arg| arg == "--mcp-config"),
        "{command:?}"
    );
    assert!(command.iter().any(|arg| arg == "mcp__wf"), "{command:?}");
    assert!(
        prompt.contains("`submit` tool (mcp__wf__submit)"),
        "{prompt}"
    );
    assert!(prompt.contains("Checks: `tests`."), "{prompt}");
    assert!(!prompt.contains("--outcome"), "{prompt}");
}

#[test]
fn a_script_worker_keeps_the_submit_command_even_when_the_factory_serves_tools() {
    let script = lane::Script {
        command: vec![String::from("claude"), String::from("--scripted")],
    };
    let (command, prompt) = launched_with_tools(&script);
    assert_eq!(command, ["claude", "--scripted"]);
    assert!(prompt.contains("--outcome done"), "{prompt}");
    assert!(!prompt.contains("mcp__wf"), "{prompt}");
}

fn submits_then(then: Vec<Observed>) -> (Said, Harness) {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(SessionPlan {
        greeting: Some(String::from("hello, world")),
        submits: vec![(Submitted::Done, String::from("wrote it"))],
        then,
        ..SessionPlan::default()
    });
    harness.os.on_stop(|_| Some(Observed::Absent));
    let said = {
        let mut store = harness.store();
        let mut setup = harness.setup(&mut store, &harness.worker);
        setup.settings.poll = SignedDuration::from_secs(20);
        setup.settings.submit_grace = SignedDuration::from_secs(60);
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        let mut asked = ask("fix it");
        asked.time_limit = SignedDuration::from_mins(30);
        cx.session(&workspace, &asked).unwrap()
    };
    (said, harness)
}

#[test]
fn a_session_that_submitted_and_keeps_running_is_stopped_after_the_grace_and_says_what_it_submitted()
 {
    let (said, harness) = submits_then(vec![Observed::Running {
        pid: 4,
        memory_in_use: None,
    }]);
    let Said::Done {
        candidate, report, ..
    } = said
    else {
        panic!("not done: {said:?}");
    };
    assert_eq!(report, "wrote it");
    assert_eq!(
        support::git(
            &harness.root,
            &["show", &format!("{}:greeting.txt", candidate.commit())]
        ),
        "hello, world"
    );
    let session = &starts_of(&harness, "claude")[0];
    assert_eq!(harness.os.stops(), vec![session.name.clone()]);
    let (note, at): (String, i64) = harness
        .sql()
        .query_row(
            "SELECT note, at FROM transition WHERE machine = 'job' AND event = 'stop'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(note, "it had submitted and kept running for 1m");
    assert_eq!(
        at,
        (support::start() + SignedDuration::from_mins(1)).as_millisecond()
    );
}

#[test]
fn a_submitted_session_another_process_saw_end_or_stopped_just_before_its_lane_stops_it_is_done() {
    for (other_stops_it, ends_as) in [(false, "exited"), (true, "stopped")] {
        let harness = Harness::new();
        let claim = harness.claim("fix the greeting");
        harness.plan(SessionPlan {
            then: vec![Observed::Running {
                pid: 4,
                memory_in_use: None,
            }],
            ..SessionPlan::done("hello, world")
        });
        harness.os.on_stop(|_| Some(Observed::Absent));
        let grace = SignedDuration::from_secs(60);
        let grace_ends = support::start() + grace;
        let mut other_store = harness.store();
        let os = AnotherLooksFirst::after(&harness.os, |os| {
            let mut jobs = jobs::Jobs::new(&mut other_store, os);
            let session = jobs.list(None).unwrap().remove(0);
            assert_eq!(session.state, machines::job::State::Running);
            if other_stops_it {
                jobs.stop(session.id, "another lane", "", grace_ends)
                    .unwrap();
            } else {
                os.set(&session.name, exited(0));
                jobs.observe(session.id, grace_ends).unwrap();
            }
        })
        .once(|_| harness.clock.now() >= grace_ends);
        let mut store = harness.store();
        let mut setup = lane::Setup {
            os: &os,
            ..harness.setup(&mut store, &harness.worker)
        };
        setup.settings.poll = SignedDuration::from_secs(20);
        setup.settings.submit_grace = grace;
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        let mut asked = ask("fix it");
        asked.time_limit = SignedDuration::from_mins(30);
        let said = cx.session(&workspace, &asked).unwrap();
        assert!(os.has_acted());
        assert!(
            matches!(&said, Said::Done { report, .. } if report == "wrote hello, world"),
            "{said:?}"
        );
        assert_eq!(harness.os.stops().len(), usize::from(other_stops_it));
        let state: String = harness
            .sql()
            .query_row("SELECT state FROM job", [], |row| row.get(0))
            .unwrap();
        assert_eq!(state, ends_as);
    }
}

#[test]
fn a_session_that_exits_by_itself_within_the_grace_after_submitting_is_never_asked_to_stop() {
    let (said, harness) = submits_then(vec![
        Observed::Running {
            pid: 4,
            memory_in_use: None,
        },
        Observed::Running {
            pid: 4,
            memory_in_use: None,
        },
        exited(0),
    ]);
    assert!(matches!(said, Said::Done { .. }), "{said:?}");
    assert!(harness.os.stops().is_empty(), "{:?}", harness.os.stops());
}

#[test]
fn the_candidate_commit_is_titled_by_the_unit_and_carries_the_report_as_its_body() {
    let report =
        "Changed the greeting.\n\n# Evidence\n- check-greeting passes\n- no other file touched";
    let (said, harness) = said(SessionPlan {
        greeting: Some(String::from("hello, world")),
        submits: vec![(Submitted::Done, String::from(report))],
        then: vec![exited(0)],
        ..SessionPlan::default()
    });
    let Said::Done { candidate, .. } = said else {
        panic!("not done: {said:?}");
    };
    let message = support::git(
        &harness.root,
        &["log", "-1", "--format=%B", candidate.commit()],
    );
    assert_eq!(message, format!("unit 1: fix the greeting\n\n{report}"));
}

fn title_of(harness: &Harness, commit: &str) -> String {
    support::git(&harness.root, &["log", "-1", "--format=%s", commit])
}

fn wrote(file: &str, outcome: Submitted, report: &str) -> SessionPlan {
    SessionPlan {
        writes: vec![(String::from(file), String::from(file))],
        ..SessionPlan::says(outcome, report)
    }
}

#[test]
fn each_later_commit_of_a_unit_is_titled_by_its_session_and_the_start_of_its_report() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &claim);
    let workspace = cx.workspace().unwrap();
    for (plan, title) in [
        (
            SessionPlan::says(Submitted::HandsBack, "Nothing written."),
            "seed",
        ),
        (
            wrote("a", Submitted::Done, "Wrote a."),
            "unit 1: fix the greeting",
        ),
        (
            wrote("b", Submitted::Done, "# Summary\n\nWrote b. Then more."),
            "unit 1, attempt 1, session 3: Wrote b",
        ),
        (
            wrote("c", Submitted::Done, "```\ncode\n```"),
            "unit 1, attempt 1, session 4: fix the greeting",
        ),
        (
            wrote("d", Submitted::HandsBack, "The network is down."),
            "unit 1, attempt 1, session 5: The network is down",
        ),
    ] {
        harness.plan(plan);
        cx.session(&workspace, &ask("fix it")).unwrap();
        assert_eq!(title_of(&harness, &harness.branch(1)), title);
    }
}

#[test]
fn a_commit_step_that_runs_again_gives_the_same_title_and_no_second_commit() {
    for (sessions, title) in [
        (1, "unit 1: fix the greeting"),
        (2, "unit 1, attempt 1, session 2: Wrote it"),
    ] {
        for commit_was_lost in [false, true] {
            let harness = Harness::new();
            let claim = harness.claim("fix the greeting");
            let mut store = harness.store();
            let mut setup = harness.setup(&mut store, &harness.worker);
            let branch = harness.branch(1);
            let on_the_branch = |args: &[&str]| support::git(&harness.root, args);
            let mut cx = Cx::new(&mut setup, &claim);
            let workspace = cx.workspace().unwrap();
            for nth in 1..sessions {
                harness.plan(wrote(&format!("{nth}"), Submitted::Done, "Wrote it."));
                cx.session(&workspace, &ask("fix it")).unwrap();
            }
            harness.plan(wrote("last", Submitted::Done, "Wrote it."));
            let died = support::dying_before_the_result(&harness, || {
                cx.session(&workspace, &ask("fix it"))
            });
            assert!(died.is_err(), "{died:?}");
            let head = on_the_branch(&["rev-parse", &branch]);
            assert_eq!(title_of(&harness, &branch), title);
            if commit_was_lost {
                support::git(&workspace.path, &["reset", "-q", "--soft", "HEAD~1"]);
            }

            let mut cx = Cx::new(&mut setup, &claim);
            let workspace = cx.workspace().unwrap();
            for _ in 0..sessions {
                cx.session(&workspace, &ask("fix it")).unwrap();
            }
            assert_eq!(title_of(&harness, &branch), title);
            let made = format!("{}..{branch}", workspace.base);
            let count = on_the_branch(&["rev-list", "--count", &made]);
            assert_eq!(count, sessions.to_string());
            if !commit_was_lost {
                assert_eq!(on_the_branch(&["rev-parse", &branch]), head);
            }
            assert_eq!(starts_of(&harness, "claude").len(), sessions);
        }
    }
}

#[test]
fn a_later_attempt_names_itself_in_the_title_even_after_work_no_session_recorded() {
    let harness = Harness::new();
    let first = harness.claim("fix the greeting");
    let mut store = harness.store();
    {
        let mut setup = harness.setup(&mut store, &harness.worker);
        let workspace = Cx::new(&mut setup, &first).workspace().unwrap();
        std::fs::write(workspace.path.join("half.txt"), "half").unwrap();
    }
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.expire();
    let second = harness.claim_next("lane");
    assert_eq!(second.attempt, 2);
    let mut setup = harness.setup(&mut store, &harness.worker);
    let mut cx = Cx::new(&mut setup, &second);
    let workspace = cx.workspace().unwrap();
    assert_eq!(
        title_of(&harness, &workspace.head),
        "unit 1: fix the greeting"
    );
    harness.plan(wrote("a", Submitted::Done, "Wrote a."));
    let said = cx.session(&workspace, &ask("fix it")).unwrap();
    let Said::Done { candidate, .. } = said else {
        panic!("not done: {said:?}");
    };
    assert_eq!(
        title_of(&harness, candidate.commit()),
        "unit 1, attempt 2, session 1: Wrote a"
    );
}

fn done_then_left(harness: &Harness, store: &mut store::Store, claim: &tracker::Claim, file: &str) {
    let mut setup = harness.setup(store, &harness.worker);
    let mut cx = Cx::new(&mut setup, claim);
    let workspace = cx.workspace().unwrap();
    harness.plan(wrote(file, Submitted::Done, "Wrote it."));
    cx.session(&workspace, &ask("fix it")).unwrap();
    support::open_session(harness, claim, &ask("fix the review's findings"));
    std::fs::write(workspace.path.join(format!("{file}-half")), "half").unwrap();
}

fn titles_of_the_unit(harness: &Harness) -> Vec<String> {
    let made = format!("origin/main..{}", harness.branch(1));
    support::git(&harness.root, &["log", "--reverse", "--format=%s", &made])
        .lines()
        .map(String::from)
        .collect()
}

#[test]
fn tidy_signs_left_work_with_the_last_sessions_model() {
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    setup.repo.commits = signing::configured(&harness.root);
    setup.settings.tools_command = Some(vec!["toy".into(), "mcp".into()]);
    setup.named_workers.insert(
        "editor".into(),
        std::sync::Arc::new(lane::Codex::new("chosen")),
    );
    let hook = harness.root.join(".git/hooks/pre-commit");
    {
        let mut cx = Cx::new(&mut setup, &claim);
        let workspace = cx.workspace().unwrap();
        harness.plan(SessionPlan::writes("first", "done"));
        cx.session(&workspace, &ask("begin")).unwrap();
        os::write_program(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        harness.plan(SessionPlan::writes("second", "left"));
        let mut asked = ask("finish");
        asked.worker = Some(lane::WorkerChoice::named("editor"));
        let stopped = cx.session(&workspace, &asked).unwrap_err();
        assert!(stopped.to_string().contains("commit -q"), "{stopped}");
    }
    std::fs::remove_file(hook).unwrap();
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.expire();
    lane::tidy(&mut setup).unwrap();
    let branch = harness.branch(1);
    assert_eq!(
        support::git(&harness.root, &["show", &format!("{branch}:second")]),
        "left"
    );
    signing::verified(&harness.root, &branch, "chosen");
}

#[test]
fn work_left_after_an_earlier_commit_is_titled_by_the_attempt_and_session_that_left_it() {
    let harness = Harness::new();
    let first = harness.claim("fix the greeting");
    let mut store = harness.store();
    done_then_left(&harness, &mut store, &first, "a");
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.expire();
    lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
    let mut titles = vec![
        "unit 1: fix the greeting",
        "unit 1, attempt 1, session 2: fix the greeting",
    ];
    assert_eq!(titles_of_the_unit(&harness), titles, "tidy keeps it");

    let second = harness.claim_next("lane");
    done_then_left(&harness, &mut store, &second, "b");
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.expire();
    let third = harness.claim_next("lane");
    let path = {
        let mut setup = harness.setup(&mut store, &harness.worker);
        Cx::new(&mut setup, &third).workspace().unwrap().path
    };
    titles.extend([
        "unit 1, attempt 2, session 1: Wrote it",
        "unit 1, attempt 2, session 2: fix the greeting",
    ]);
    assert_eq!(
        titles_of_the_unit(&harness),
        titles,
        "the next attempt keeps it"
    );

    std::fs::write(path.join("c-half"), "half").unwrap();
    harness.clock.advance(SignedDuration::from_mins(31));
    harness.expire();
    lane::tidy(&mut harness.setup(&mut store, &harness.worker)).unwrap();
    titles.push("unit 1, attempt 3: fix the greeting");
    assert_eq!(
        titles_of_the_unit(&harness),
        titles,
        "an attempt with no session names none"
    );
}

#[test]
fn work_a_program_left_after_its_sessions_commit_is_titled_apart_from_it() {
    fn fix_then_leave(cx: &mut Cx<'_>, _: &tracker::Unit) -> Result<lane::Outcome, lane::Stop> {
        let workspace = cx.workspace()?;
        cx.session(&workspace, &ask("fix it"))?;
        std::fs::write(workspace.path.join("half"), "half").unwrap();
        Ok(lane::Outcome::Cant {
            why: String::from("the server is down"),
        })
    }
    let harness = Harness::new();
    let claim = harness.claim("fix the greeting");
    harness.plan(wrote("a", Submitted::Done, "Wrote a."));
    let mut store = harness.store();
    let mut setup = harness.setup(&mut store, &harness.worker);
    lane::run(&mut setup, fix_then_leave, &claim);
    assert_eq!(
        titles_of_the_unit(&harness),
        [
            "unit 1: fix the greeting",
            "unit 1, attempt 1, session 1: fix the greeting"
        ]
    );
}

#[test]
fn work_a_session_leaves_without_saying_done_is_committed_to_the_unit_branch_with_how_it_ended() {
    let cases = [
        (
            SessionPlan {
                writes: vec![(String::from("half.txt"), String::from("half"))],
                ..SessionPlan::says(Submitted::HandsBack, "the network is down")
            },
            "hands_back: the network is down",
        ),
        (
            SessionPlan {
                writes: vec![(String::from("half.txt"), String::from("half"))],
                ..SessionPlan::ends(vec![exited(3)])
            },
            "lost: exit code 3",
        ),
        (
            SessionPlan {
                writes: vec![(String::from("half.txt"), String::from("half"))],
                ..SessionPlan::ends(vec![exited(0)])
            },
            "silent",
        ),
    ];
    for (plan, ended) in cases {
        let (_, harness) = said(plan);
        assert_eq!(
            support::git(
                &harness.root,
                &["log", "-1", "--format=%B", &harness.branch(1)]
            ),
            format!(
                "unit 1: fix the greeting\n\nWork left by attempt 1, whose session ended {ended}."
            )
        );
        assert_eq!(
            support::git(
                &harness.root,
                &["show", &format!("{}:half.txt", harness.branch(1))]
            ),
            "half"
        );
    }
}
