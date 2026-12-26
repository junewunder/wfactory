use std::process::{Command, Stdio};

use jobs::JobId;
use test_services::MadeOnce;
use wf::report::shell::read_command;

use super::*;

const LOOKS_AGAIN: &str = "sleep 5";
const LOOKS_AGAIN_TEN_TIMES: &str = "looks=$((looks + 1)); [ $looks -lt 10 ] || exit 9; sleep 0.05";
const NEVER_ENDED: i32 = 9;

fn advice_on(command: &str) -> Option<Advice> {
    let loops = read_command(command, Path::new("/")).loops;
    let found = loops.iter().find_map(|found| match found.place {
        Place::ThisMachine => finds_itself(found, "/bin/bash", System::Linux),
        _ => of_its_own_shell(found),
    })?;
    Some(found.advice())
}

fn refuses(command: &str) -> Advice {
    advice_on(command).unwrap_or_else(|| panic!("{command} was let through"))
}

#[test]
fn a_loop_whose_search_always_finds_its_own_shell_is_refused() {
    for command in [
        "until ! pgrep -f \"run.sh\" >/dev/null; do sleep 5; done",
        "while pgrep -f run.sh >/dev/null 2>&1; do sleep 5; done",
        "./run.sh & until ! pgrep -f run.sh; do sleep 5; done; echo finished",
        "while sudo pgrep -af run.sh; do sleep 5; done",
        "while pgrep --quiet -f run.sh; do sleep 5; done",
        "until [ -e a ]; ! pgrep -f run.sh; do sleep 5; done",
        "until ! pgrep -f run.sh && [ -e finished ]; do sleep 5; done",
        "while pgrep -f run.sh || [ -e going ]; do sleep 5; done",
        "until ! pgrep bash; do sleep 5; done",
        "p=run.sh; until ! pgrep -f \"$p\"; do sleep 5; done",
        "while pgrep -f run.sh | grep -q .; do sleep 5; done",
        "while [ -n \"$(pgrep -f run.sh)\" ]; do sleep 5; done",
        "until [ ! \"$(pgrep -f run.sh | head -1)\" ]; do sleep 5; done",
        "until [[ -z $(pgrep -f run.sh) ]]; do sleep 5; done",
        "until test \"$(pgrep -f run.sh | wc -l)\" -eq 0; do sleep 5; done",
        "until [ $(ps -ef | grep -c run.sh) = 0 ]; do sleep 5; done",
        "until ! ps aux | grep run.sh; do sleep 5; done",
        "until ! ps -eo args | grep -E 'other|run.sh'; do sleep 5; done",
        "nohup bash -c 'while pgrep -f run.sh; do sleep 5; done; ./next.sh' &",
        "bash <<'EOF'\nwhile pgrep -f run.sh; do sleep 5; done\nEOF",
        "ssh host 'until ! pgrep -f run.sh >/dev/null; do sleep 5; done'",
        "timeout 60 ssh host 'until ! pgrep -f run.sh; do sleep 5; done'",
    ] {
        let Advice { reason, .. } = refuses(command);
        assert!(reason.contains("never ends"), "{command}: {reason}");
    }
}

#[test]
fn every_loop_that_may_end_passes() {
    for command in [
        "until ! pgrep -A -f run.sh >/dev/null; do sleep 5; done",
        "until ! pgrep -Af run.sh; do sleep 5; done",
        "until ! pgrep --ignore-ancestors -f run.sh; do sleep 5; done",
        "until ! pgrep -x run; do sleep 5; done",
        "until ! pgrep run; do sleep 5; done",
        "until ! pgrep -f '[r]un.sh'; do sleep 5; done",
        "until ! pgrep -f \"$NAME\"; do sleep 5; done",
        "until ! pgrep -P 12 -f run.sh; do sleep 5; done",
        "until pgrep -f run.sh; do sleep 5; done",
        "while ! pgrep -f run.sh; do sleep 5; done",
        "until ! pgrep -f run.sh || [ -e finished ]; do sleep 5; done",
        "while pgrep -f run.sh && [ -e going ]; do sleep 5; done",
        "while ! ( pgrep -f run.sh ); do sleep 5; done",
        "while pgrep -f run.sh; do sleep 5; [ -e finished ] && break; done",
        "timeout 60 bash -c 'while pgrep -f run.sh; do sleep 5; done'",
        "until ! pgrep -f run.sh | grep -v $$; do sleep 5; done",
        "until ! pgrep -af run.sh | grep -v until; do sleep 5; done",
        "until [ \"$(pgrep -fc run.sh)\" -le 1 ]; do sleep 5; done",
        "until ! ps aux | grep '[r]un.sh'; do sleep 5; done",
        "until ! ps aux | grep run.sh | grep -v until; do sleep 5; done",
        "until ! ps -p 12; do sleep 5; done",
        "until ! ps -e | grep run.sh; do sleep 5; done",
        "until ! ssh host pgrep -f run.sh; do sleep 5; done",
        "ssh host 'until ! pgrep -A -f run.sh; do sleep 5; done'",
        "ssh host bash -s <<'EOF'\nuntil ! pgrep -f run.sh; do sleep 5; done\nEOF",
        "until curl -s localhost:8080; do sleep 1; done",
        "while true; do sleep 5; done",
        "while kill -0 12; do sleep 5; done",
        "pgrep -f run.sh",
    ] {
        assert_eq!(advice_on(command), None, "{command}");
    }
}

#[test]
fn a_shell_kept_out_only_by_the_word_grep_is_refused_without_saying_that_the_loop_never_ends() {
    for command in [
        "until ! ps aux | grep run.sh | grep -v grep; do sleep 5; done",
        "while ps -ef | grep -v grep | grep -q run.sh; do sleep 5; done",
        "while [ -n \"$(ps aux | grep run.sh | grep -v grep)\" ]; do sleep 5; done",
    ] {
        let Advice { reason, instead } = refuses(command);
        assert!(!reason.contains("never ends"), "{command}: {reason}");
        assert!(instead.contains("pgrep -A -f run.sh"), "{instead}");
    }
}

#[test]
fn the_form_given_instead_is_one_the_guard_lets_through() {
    for (command, given) in [
        (
            "until ! pgrep -f run.sh; do sleep 5; done",
            vec!["pgrep -A -f run.sh", "pgrep -f '[r]un.sh'"],
        ),
        (
            "./run.sh & until ! pgrep -f run.sh; do sleep 5; done",
            vec!["pgrep -A -f run.sh"],
        ),
        (
            "while ps aux | grep -i 'run me'; do sleep 5; done",
            vec!["pgrep -A -f -i 'run me'", "pgrep -f -i '[r]un me'"],
        ),
    ] {
        let instead = refuses(command).instead;
        let forms: Vec<&str> = instead
            .lines()
            .filter_map(|line| line.split_once(": ").map(|(_, form)| form))
            .collect();
        assert_eq!(forms, given, "{command}");
        for form in forms {
            let again = format!("while {form}; do sleep 5; done");
            assert_eq!(advice_on(&again), None, "{again}");
        }
    }
}

fn ends_by_itself(command: &str) -> bool {
    let ran = Command::new("bash")
        .args(["-c", command])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .unwrap();
    match ran.code() {
        Some(0) => true,
        Some(NEVER_ENDED) => false,
        _ => panic!("{command}: {ran}"),
    }
}

#[test]
fn the_shell_agrees_on_which_loops_end() {
    let never = Some("never ends");
    let only_by_a_word = Some("Only the word grep");
    for (nth, (command, refused_as)) in [
        ("until ! pgrep -f NAME; do BODY; done", never),
        ("until ! pgrep -A -f NAME; do BODY; done", None),
        ("until ! pgrep -f 'BRACKETED'; do BODY; done", None),
        ("while [ -n \"$(pgrep -f NAME)\" ]; do BODY; done", never),
        ("until ! ps aux | grep NAME; do BODY; done", never),
        ("until ! ps aux | grep 'BRACKETED'; do BODY; done", None),
        (
            "until ! ps aux | grep NAME | grep -v grep; do BODY; done",
            only_by_a_word,
        ),
        ("until ! ps -e | grep NAME; do BODY; done", None),
        (
            "bash -s <<'EOF'\nwhile pgrep -f NAME; do BODY; done\nEOF",
            never,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let rest = format!("aits{}x{nth}y", std::process::id());
        let command = command
            .replace("BRACKETED", &format!("[w]{rest}"))
            .replace("NAME", &format!("w{rest}"));
        let typed = command.replace("BODY", LOOKS_AGAIN);
        let reason = advice_on(&typed).map(|advice| advice.reason);
        match (refused_as, reason) {
            (None, None) => {}
            (Some(told), Some(reason)) => assert!(reason.contains(told), "{typed}: {reason}"),
            (_, reason) => panic!("{typed}: {reason:?}"),
        }
        let bounded = command.replace("BODY", LOOKS_AGAIN_TEN_TIMES);
        assert_eq!(ends_by_itself(&bounded), refused_as != never, "{bounded}");
    }
}

struct State {
    dir: tempfile::TempDir,
    service_prefix: String,
}

impl State {
    fn new() -> State {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["mine/.wf/jobs", "other/jobs"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        static MADE: MadeOnce = MadeOnce::new();
        let open = |folder: &Path| {
            let database = folder.join(wf::DATABASE_FILE);
            store::Store::open(&database, uuid::Uuid::now_v7()).unwrap()
        };
        let state_dir = dir.path().join("mine/.wf");
        MADE.put_in(&state_dir, |folder| drop(open(folder)))
            .unwrap();
        let store = open(&state_dir);
        State {
            service_prefix: jobs::name_prefix(&store.id().to_string()),
            dir,
        }
    }

    fn watched_by(&self, command: &str) -> Vec<i64> {
        let checkout = self.dir.path().join("mine");
        let state_dir = checkout.join(".wf");
        let command = command
            .replace("STATE", &state_dir.to_string_lossy())
            .replace("PREFIX-", &self.service_prefix);
        let loops = read_command(&command, &checkout).loops;
        watched(&loops, &JobsHere::in_state(&state_dir))
            .into_iter()
            .map(|JobId(id)| id)
            .collect()
    }
}

#[test]
fn a_loop_that_watches_a_job_of_this_state_names_the_job() {
    let state = State::new();
    for command in [
        "until grep -q finished STATE/jobs/12.out; do sleep 5; done",
        "until grep -q finished .wf/jobs/12.out; do sleep 5; done",
        "cd .wf/jobs && until grep -q finished 12.out; do sleep 5; done",
        "f=.wf/jobs/12.out; while ! grep -q finished \"$f\"; do sleep 5; done",
        "until [ -s .wf/jobs/12.out ]; do sleep 5; done",
        "until [[ $(tail -1 .wf/jobs/12.out) == finished ]]; do sleep 5; done",
        "while true; do tail -3 .wf/jobs/12.out; sleep 30; done",
        "for i in $(seq 9); do grep finished .wf/jobs/12.out && break; sleep 5; done",
        "while systemctl --user is-active -q PREFIX-12; do sleep 5; done",
        "until ! systemctl --user status PREFIX-12.service; do sleep 5; done",
        "until journalctl --user -u PREFIX-12 | grep finished; do sleep 5; done",
    ] {
        assert_eq!(state.watched_by(command), [12], "{command}");
    }
    let two = "until grep a .wf/jobs/3.out .wf/jobs/4.out; do sleep 5; done";
    assert_eq!(state.watched_by(two), [3, 4]);
}

#[test]
fn a_loop_that_waits_for_anything_else_names_no_job() {
    let state = State::new();
    for command in [
        "until grep -q finished ../other/jobs/12.out; do sleep 5; done",
        "until grep -q finished 12.out; do sleep 5; done",
        "until grep -q finished .wf/jobs/notes.out; do sleep 5; done",
        "while systemctl --user is-active wf-00000000-12; do sleep 5; done",
        "while systemctl --user is-active other-12; do sleep 5; done",
        "until curl -s localhost; do tail -1 .wf/jobs/12.out; sleep 1; done",
        "until [ -e finished ]; do tail -1 .wf/jobs/12.out; sleep 1; done",
        "while read -r line; do echo \"$line\"; done < .wf/jobs/12.out",
        "for id in 1 2; do tail -1 .wf/jobs/12.out; done",
        "ssh host 'until grep -q finished STATE/jobs/12.out; do sleep 5; done'",
        "until curl -s localhost; do sleep 1; done; cat .wf/jobs/12.out",
    ] {
        assert_eq!(state.watched_by(command), [0; 0], "{command}");
    }
}

#[test]
fn a_watched_job_is_refused_with_its_id_and_each_call_that_waits_for_it() {
    let one = watched_job::advice(&[JobId(12)].into(), "/bin/factory");
    assert!(one.reason.contains("job 12"), "{one:?}");
    for told in [
        "job tool with id 12",
        "run_check again",
        "/bin/factory job wait 12 --timeout",
    ] {
        assert!(one.instead.contains(told), "{told}: {one:?}");
    }
    let two = watched_job::advice(&[JobId(3), JobId(4)].into(), "/bin/factory");
    assert!(two.instead.contains("job wait 3 4"), "{two:?}");
}
