#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use experiments::{ArmSessions, DefaultArm, LookBack, LookBacks, LookedBack};
use jiff::Timestamp;

fn sessions(started: usize, judged: usize) -> ArmSessions {
    ArmSessions {
        started,
        judged,
        matching: 1,
    }
}

fn look_back(fingerprint_after: &str, friction: &str) -> LookBack {
    LookBack {
        adoption: "A-001".parse().unwrap(),
        default_arm: DefaultArm {
            fingerprint_before: String::from("made-up-old"),
            fingerprint_after: String::from(fingerprint_after),
        },
        friction: String::from(friction),
        before: sessions(20, 20),
        after: sessions(20, 20),
        recorded_at: Timestamp::UNIX_EPOCH,
    }
}

#[test]
fn each_side_needs_twenty_judged_sessions_and_none_started_after_is_not_active() {
    let enough = sessions(20, 20);
    for (before, after, answer) in [
        (enough, sessions(0, 0), LookedBack::NotActiveYet),
        (enough, sessions(1, 0), LookedBack::TooFewSessions),
        (enough, sessions(30, 19), LookedBack::TooFewSessions),
        (sessions(30, 19), enough, LookedBack::TooFewSessions),
        (enough, enough, LookedBack::Compared),
    ] {
        assert_eq!(
            LookedBack::at(&before, &after),
            answer,
            "{before:?} {after:?}"
        );
    }
}

#[test]
fn one_adoption_arm_and_friction_are_recorded_once_and_a_corrected_arm_again() {
    let state = tempfile::tempdir().unwrap();
    let kept = LookBacks::of_state_dir(state.path());
    assert_eq!(kept.all().unwrap(), []);
    let first = look_back("made-up-new", "command:1a2b3c4d");
    assert!(kept.record_once(&first).unwrap());
    let later = LookBack {
        after: sessions(90, 80),
        ..first.clone()
    };
    assert!(!kept.record_once(&later).unwrap());
    let corrected = look_back("made-up-newer", "command:1a2b3c4d");
    let other = look_back("made-up-new", "command:00000000");
    assert!(kept.record_once(&corrected).unwrap());
    assert!(kept.record_once(&other).unwrap());
    assert_eq!(kept.all().unwrap(), [first, corrected, other]);
}

#[test]
fn a_file_that_holds_no_look_backs_is_named_with_the_fix() {
    let state = tempfile::tempdir().unwrap();
    let folder = state.path().join(experiments::LOOK_BACKS_DIRECTORY);
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("recorded.json"), "{").unwrap();
    let kept = LookBacks::of_state_dir(state.path());
    let refused = kept.all().unwrap_err().to_string();
    assert!(refused.contains("move it away"), "{refused}");
    assert!(
        kept.record_once(&look_back("made-up-new", "command:1a2b3c4d"))
            .is_err()
    );
}
