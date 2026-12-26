#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::path::Path;
use std::time::Duration;

use os::{How, JobSpec, Observed};

use support::{Runner, Unit, random_hex, until_output};

macro_rules! on_every_runner {
    ($($case:ident,)+) => {
        mod systemd {
            $(#[test]
            #[cfg_attr(not(target_os = "linux"), ignore = "starts jobs under systemd")]
            fn $case() {
                super::$case::<os::Systemd>();
            })+
        }

        mod supervised {
            $(#[test]
            fn $case() {
                super::$case::<os::Supervised>();
            })+
        }
    };
}

on_every_runner! {
    true_ends_exited_0_and_stays_until_forgotten,
    a_forgotten_job_that_takes_a_second_to_stop_is_gone_when_forget_returns,
    exit_3_is_exited_3,
    a_job_past_its_time_limit_is_stopped_and_reads_as_timed_out,
    a_job_that_exits_inside_its_limit_did_not_time_out,
    sleep_runs_with_a_pid_until_stopped,
    a_shell_that_kills_itself_is_signaled_9_so_dollars_reach_it,
    a_name_never_started_is_absent,
    output_lands_in_the_file_both_streams,
    env_reaches_the_job_and_dir_is_its_working_directory,
    names_finds_running_and_kept_jobs_by_prefix_only,
    an_empty_command_is_refused_and_leaves_no_output,
    a_job_that_ignores_its_stop_is_killed_at_the_timeout_without_a_core_dump,
    forget_waits_out_a_stop_timeout_longer_than_the_call_limit_and_leaves_nothing_loaded,
    forget_with_no_stop_timeout_given_waits_out_the_one_the_job_was_started_with,
    a_job_that_ignores_the_end_of_its_time_limit_is_killed_and_reads_as_timed_out,
    a_missing_program_is_refused_by_start_and_named_and_leaves_no_job,
    a_program_named_by_a_relative_path_is_found_in_the_jobs_folder,
    two_starts_of_one_name_leave_one_job,
}

fn true_ends_exited_0_and_stays_until_forgotten<R: Runner>() {
    let unit = Unit::<R>::new("true");
    unit.start(&["true"]);
    let end = unit.ended();
    assert_eq!(end.how, How::Exited { code: 0 });
    assert!(end.ended_at.is_some(), "{end:?}");
    assert_eq!(unit.observe(), Observed::Ended(end));
    unit.os.forget(&unit.name, None).unwrap();
    assert_eq!(unit.observe(), Observed::Absent);
}

fn a_forgotten_job_that_takes_a_second_to_stop_is_gone_when_forget_returns<R: Runner>() {
    let unit = Unit::<R>::new("slowstop");
    unit.start(&[
        "sh",
        "-c",
        "trap 'sleep 1; exit 0' TERM; echo trapped; while :; do sleep 0.1; done",
    ]);
    until_output(&unit, "trapped");
    unit.os.forget(&unit.name, None).unwrap();
    assert_eq!(unit.observe(), Observed::Absent);
}

fn exit_3_is_exited_3<R: Runner>() {
    let unit = Unit::<R>::new("exit3");
    unit.start(&["sh", "-c", "exit 3"]);
    assert_eq!(unit.ended().how, How::Exited { code: 3 });
}

fn a_job_past_its_time_limit_is_stopped_and_reads_as_timed_out<R: Runner>() {
    let unit = Unit::<R>::new("limit");
    let mut spec = unit.spec(&["sleep", "30"]);
    spec.time_limit = Some(Duration::from_secs(1));
    unit.os.start(&spec).unwrap();
    let end = unit.ended();
    assert!(end.timed_out, "{end:?}");
}

fn a_job_that_exits_inside_its_limit_did_not_time_out<R: Runner>() {
    let unit = Unit::<R>::new("inside");
    let mut spec = unit.spec(&["true"]);
    spec.time_limit = Some(Duration::from_secs(30));
    unit.os.start(&spec).unwrap();
    let end = unit.ended();
    assert_eq!((end.how, end.timed_out), (How::Exited { code: 0 }, false));
}

fn sleep_runs_with_a_pid_until_stopped<R: Runner>() {
    let unit = Unit::<R>::new("sleep");
    unit.start(&["sleep", "30"]);
    let running = unit.until(|seen| matches!(seen, Observed::Running { .. }));
    assert!(matches!(running, Observed::Running { pid, .. } if pid > 0));
    unit.os.stop(&unit.name).unwrap();
    let after = unit.until(|seen| {
        !matches!(
            seen,
            Observed::Running { .. } | Observed::Starting | Observed::Unknown { .. }
        )
    });
    assert!(
        matches!(after, Observed::Absent | Observed::Ended(_)),
        "{after:?}"
    );
}

fn a_shell_that_kills_itself_is_signaled_9_so_dollars_reach_it<R: Runner>() {
    let unit = Unit::<R>::new("kill9");
    unit.start(&["sh", "-c", "kill -9 $$"]);
    assert_eq!(unit.ended().how, How::Signaled { signal: 9 });
}

fn a_name_never_started_is_absent<R: Runner>() {
    let unit = Unit::<R>::new("never");
    assert_eq!(unit.observe(), Observed::Absent);
    unit.os.forget(&unit.name, None).unwrap();
    unit.os.stop(&unit.name).unwrap();
}

fn output_lands_in_the_file_both_streams<R: Runner>() {
    let unit = Unit::<R>::new("output");
    unit.start(&["sh", "-c", "echo to-stdout; echo to-stderr >&2"]);
    unit.ended();
    let written = std::fs::read_to_string(unit.output()).unwrap();
    assert!(written.contains("to-stdout"), "{written}");
    assert!(written.contains("to-stderr"), "{written}");
}

fn env_reaches_the_job_and_dir_is_its_working_directory<R: Runner>() {
    let unit = Unit::<R>::new("env");
    let mut spec = unit.spec(&["sh", "-c", "echo \"value=$WF_TEST_VALUE\"; pwd"]);
    spec.env
        .insert(String::from("WF_TEST_VALUE"), String::from("a b $HOME"));
    unit.os.start(&spec).unwrap();
    assert_eq!(unit.ended().how, How::Exited { code: 0 });
    let written = std::fs::read_to_string(unit.output()).unwrap();
    let dir = unit.dir.path().canonicalize().unwrap();
    assert_eq!(
        written,
        format!("value=a b $HOME\n{}\n", dir.display()),
        "{written}"
    );
}

fn names_finds_running_and_kept_jobs_by_prefix_only<R: Runner>() {
    let prefix = format!("wf-test-{}-", random_hex());
    let running = Unit::<R>::named(format!("{prefix}running"));
    let kept = running.beside(format!("{prefix}kept"));
    let other = running.beside(format!("wf-test-{}-other", random_hex()));
    running.start(&["sleep", "30"]);
    kept.start(&["true"]);
    other.start(&["sleep", "30"]);
    kept.ended();
    running.until(|seen| matches!(seen, Observed::Running { .. }));
    let names = running.os.names(&prefix).unwrap();
    assert_eq!(names, vec![kept.name.clone(), running.name.clone()]);
    assert!(!names.contains(&other.name));
}

fn an_empty_command_is_refused_and_leaves_no_output<R: Runner>() {
    let unit = Unit::<R>::new("empty");
    let refused = unit.os.start(&unit.spec(&[])).unwrap_err();
    assert!(matches!(refused, os::StartError::EmptyCommand(_)));
    assert!(!Path::new(&unit.output()).exists());
}

fn a_job_that_ignores_its_stop_is_killed_at_the_timeout_without_a_core_dump<R: Runner>() {
    let unit = Unit::<R>::new("ignoresterm");
    let mut spec = unit.spec(&["sh", "-c", "trap '' TERM; echo trapped; sleep 30"]);
    spec.stop_timeout = Duration::from_secs(1);
    unit.os.start(&spec).unwrap();
    unit.until(|seen| matches!(seen, Observed::Running { .. }));
    until_output(&unit, "trapped");
    unit.os.stop(&unit.name).unwrap();
    let after = unit.until(|seen| {
        !matches!(
            seen,
            Observed::Running { .. } | Observed::Starting | Observed::Unknown { .. }
        )
    });
    match after {
        Observed::Absent => {}
        Observed::Ended(end) => assert_eq!(end.how, How::Signaled { signal: 9 }),
        other => panic!("{other:?}"),
    }
}

fn forget_waits_out_a_stop_timeout_longer_than_the_call_limit_and_leaves_nothing_loaded<
    R: Runner,
>() {
    let unit = Unit::<R>::new("outlasts");
    let mut spec = unit.spec(&["sh", "-c", "trap '' TERM; echo trapped; sleep 60"]);
    spec.stop_timeout = os::DEFAULT_LIMIT + Duration::from_secs(2);
    unit.os.start(&spec).unwrap();
    until_output(&unit, "trapped");
    unit.os.forget(&unit.name, Some(spec.stop_timeout)).unwrap();
    assert_eq!(unit.observe(), Observed::Absent);
}

fn forget_with_no_stop_timeout_given_waits_out_the_one_the_job_was_started_with<R: Runner>() {
    let unit = Unit::<R>::new("outlastsorphan");
    let mut spec = unit.spec(&["sh", "-c", "trap '' TERM; echo trapped; sleep 60"]);
    spec.stop_timeout = os::DEFAULT_LIMIT + Duration::from_secs(2);
    unit.os.start(&spec).unwrap();
    until_output(&unit, "trapped");
    unit.os.forget(&unit.name, None).unwrap();
    assert_eq!(unit.observe(), Observed::Absent);
}

fn a_job_that_ignores_the_end_of_its_time_limit_is_killed_and_reads_as_timed_out<R: Runner>() {
    let unit = Unit::<R>::new("ignoreslimit");
    let spec = JobSpec {
        time_limit: Some(Duration::from_secs(1)),
        stop_timeout: Duration::from_secs(1),
        ..unit.spec(&["sh", "-c", "trap '' TERM; sleep 60"])
    };
    unit.os.start(&spec).unwrap();
    let end = unit.ended();
    assert_eq!(
        (end.how, end.timed_out),
        (How::Signaled { signal: 9 }, true)
    );
}

fn a_missing_program_is_refused_by_start_and_named_and_leaves_no_job<R: Runner>() {
    let unit = Unit::<R>::new("missing");
    for program in ["wf-test-no-such-program", "bin/no-such-program"] {
        let spec = unit.spec(&[program, "--flag"]);
        let refused = unit.os.start(&spec).unwrap_err();
        assert!(
            matches!(refused, os::StartError::Refused { .. }),
            "{refused:?}"
        );
        assert_eq!(
            os::missing_program(&unit.os, &spec, &refused).as_deref(),
            Some(program),
            "{refused}"
        );
        assert_eq!(unit.observe(), Observed::Absent);
    }
}

fn a_program_named_by_a_relative_path_is_found_in_the_jobs_folder<R: Runner>() {
    let unit = Unit::<R>::new("relative");
    let script = unit.dir.path().join("where.sh");
    os::write_program(&script, "#!/bin/sh\necho \"$*\"\n").unwrap();
    unit.start(&["./where.sh", "--all"]);
    assert_eq!(unit.ended().how, How::Exited { code: 0 });
    assert_eq!(std::fs::read_to_string(unit.output()).unwrap(), "--all\n");
}

fn two_starts_of_one_name_leave_one_job<R: Runner>() {
    let unit = Unit::<R>::new("twice");
    let spec = unit.spec(&["sh", "-c", "echo ran; exec sleep 60"]);
    let started: Vec<_> = std::thread::scope(|scope| {
        let starts: Vec<_> = (0..4)
            .map(|_| {
                let (os, spec) = (unit.os.clone(), &spec);
                scope.spawn(move || os.start(spec).is_ok())
            })
            .collect();
        starts
            .into_iter()
            .map(|start| start.join().unwrap())
            .collect()
    });
    assert_eq!(started.iter().filter(|ok| **ok).count(), 1, "{started:?}");
    until_output(&unit, "ran");
    assert_eq!(
        unit.os.names(unit.name.as_str()).unwrap(),
        std::slice::from_ref(&unit.name)
    );
    unit.os.forget(&unit.name, None).unwrap();
    assert_eq!(std::fs::read_to_string(unit.output()).unwrap(), "ran\n");
}
