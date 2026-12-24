#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::net::TcpListener;
use std::path::Path;
use std::process::Command;

use support::{EDITED, World, answers, git, succeeds};
use wf::UnitState;

fn holds(repo: &Path, commit: &str) -> bool {
    Command::new("git")
        .args(["cat-file", "-e", commit])
        .current_dir(repo)
        .output()
        .unwrap()
        .status
        .success()
}

#[test]
fn a_trial_works_one_unit_apart_from_later_history_and_the_callers_state() {
    let fixture = World::new();
    let base = git(&fixture.repo(), &["rev-parse", "HEAD"]);
    git(
        &fixture.repo(),
        &["commit", "-q", "--allow-empty", "-m", "the answer"],
    );
    let later = git(&fixture.repo(), &["rev-parse", "HEAD"]);
    git(&fixture.repo(), &["push", "-q", "origin", "main"]);
    let origin_before = fixture.origin_refs();
    succeeds(fixture.trial(&["tracker", "add", "The caller's own unit"]));
    let units = || answers(fixture.trial(&["--json", "tracker", "list"]));
    let units_before = units();
    fixture.worker_first(&format!(
        r#"echo "$WF_UNIT $WF_ATTEMPT $WF_STATE_DIR" >> "$saw"
if git cat-file -e {later}; then echo 'the later commit' >> "$saw"; fi"#
    ));
    fixture.gate_first(&format!(
        r#"echo "the gate, admitted in ${{WF_ADMITTED_IN-the room of the machine}}" >> '{}'"#,
        fixture.at("saw").display()
    ));

    let at = fixture.at("world");
    let ended = fixture.runs_a_trial(&base, &fixture.freezes_an_issue(), &at);

    assert_eq!(ended.state, UnitState::Done, "{ended:?}");
    let handed_in = ended.handed_in.unwrap();
    assert_eq!(
        git(&ended.repo, &["show", &format!("{handed_in}:{EDITED}")]),
        "hello"
    );
    let origin = at.join("origin.git");
    assert_eq!(
        git(&ended.repo, &["remote", "get-url", "origin"]),
        origin.display().to_string()
    );
    for repo in [&ended.repo, &origin] {
        assert!(holds(repo, &base), "{}", repo.display());
        assert!(!holds(repo, &later), "{}", repo.display());
    }
    assert_eq!(git(&origin, &["rev-parse", "main"]), base);

    let own = format!("1 1 {}", ended.state_dir.display());
    let the_tests_folder = fixture.at("").canonicalize().unwrap();
    let gate = format!("the gate, admitted in {}", the_tests_folder.display());
    assert_eq!(
        fixture.saw(),
        [own.clone(), gate, own],
        "a work session, the gate apart from the machine's real jobs, and a review session"
    );
    let env = fixture.factory_env();
    for cleared in ["WF_UNIT=", "WF_ATTEMPT=", "WF_EFFECT=", "GIT_DIR="] {
        assert!(
            !env.iter().any(|line| line.starts_with(cleared)),
            "{cleared} reached the trial's factory"
        );
    }
    assert_eq!(units(), units_before);
    assert_eq!(fixture.origin_refs(), origin_before);
}

#[test]
fn a_trials_worker_is_refused_a_push_and_a_pull_request_before_any_connection() {
    let fixture = World::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let host = listener.local_addr().unwrap();
    let through_a_stand_in = r#"mkdir -p stand-in
printf '#!/bin/sh\necho "the stand-in ssh answers" >&2\nexit 1\n' > stand-in/ssh
chmod +x stand-in/ssh
PATH="$PWD/stand-in:$PATH" git ls-remote ssh://git@example.test/o/r.git 2>&1 | head -n 1 >> "$saw"
rm -r stand-in
LC_ALL=C git ls-remote http://127.0.0.1:9/o/r.git 2>&1 | cut -c 1-23 >> "$saw""#;
    fixture
        .gate_first(&through_a_stand_in.replace("$saw", &fixture.at("saw").display().to_string()));
    fixture.worker_first(&format!(
        r#"for url in ssh://git@{host}/o/r.git https://{host}/o/r.git; do
  if LC_ALL=C git push "$url" HEAD:main > pushed 2>&1; then echo 'pushed' >> "$saw"; fi
  head -n 1 pushed >> "$saw"; rm pushed
done
if gh pr create --title t --body b >> "$saw" 2>&1; then echo 'opened' >> "$saw"; fi"#
    ));

    let ended = fixture.runs_a_trial("main", &fixture.freezes_an_issue(), &fixture.at("world"));

    assert_eq!(ended.state, UnitState::Done, "{ended:?}");
    let refusals = [
        "ssh is refused in a trial: nothing leaves its own repository",
        "fatal: transport 'https' not allowed",
        "gh is refused in a trial: work from the assignment you were given",
    ];
    assert_eq!(
        fixture.saw(),
        [
            &refusals[..],
            &["the stand-in ssh answers", "fatal: unable to access"],
            &refusals[..]
        ]
        .concat(),
        "Leave ssh open to a test's own stand-in and http to a server it starts: tests of this repository have both, and the gate of a trial runs them"
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "something connected"
    );
    assert_eq!(fixture.gh_calls(), [""; 0]);
}

#[test]
fn a_trial_that_hands_nothing_in_says_how_its_unit_ended() {
    let fixture = World::new();
    fixture.worker_first(
        r#"eval "$WF_SUBMIT --outcome cant --report 'nobody to greet'"
exit 0"#,
    );
    let ended = fixture.runs_a_trial("main", &fixture.freezes_an_issue(), &fixture.at("world"));
    assert_eq!(ended.state, UnitState::Stuck);
    assert!(ended.note.contains("nobody to greet"), "{ended:?}");
    assert_eq!(ended.handed_in, None);
}
