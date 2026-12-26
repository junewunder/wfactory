use std::sync::atomic::{AtomicU32, Ordering};

use lane::{Submitter, VirtualClock};
use serde_json::json;

use super::*;
use crate::mcp::for_tests::lane_session;

const READS: Beside = Beside::AnyCall;
const WRITES: Beside = Beside::CallsThatWait;
const SUBMITS: Beside = Beside::CallsThatOnlyRead;

fn arrives(calls: &Calls, id: i64, beside: Beside) -> ThisCall {
    let session = lane_session(Submitter::Session, Vec::new());
    calls.arrives(json!(id), &session, (Some("a tool"), beside))
}

fn next(calls: &Calls) -> Option<u64> {
    calls.0.lock().next_to_begin()
}

fn sleeps_while(call: &ThisCall, then: impl Fn() + Send + Sync + 'static) -> SignedDuration {
    let clock = VirtualClock::new(Timestamp::UNIX_EPOCH);
    clock.on_sleep(move |_| then());
    UntilTold {
        clock: &clock,
        call,
    }
    .sleep(SignedDuration::from_hours(1));
    clock.now().duration_since(Timestamp::UNIX_EPOCH)
}

#[test]
fn only_a_cancelled_notification_cancels_and_it_names_the_request() {
    let cancelled = json!({"method": "notifications/cancelled", "params": {"requestId": "a"}});
    assert_eq!(cancels(&cancelled), Some(&json!("a")));
    let initialized = json!({"method": "notifications/initialized", "params": {"requestId": "a"}});
    assert_eq!(cancels(&initialized), None);
    assert_eq!(cancels(&json!({"method": "notifications/cancelled"})), None);
}

#[test]
fn a_call_gives_way_only_while_it_sleeps() {
    let calls = Calls::default();
    let wait = arrives(&calls, 1, WRITES);
    assert!(wait.begins());
    let other = arrives(&calls, 2, WRITES);
    assert!(!calls.0.lock().may_begin(other.number));
    let answered = Arc::new(AtomicU32::new(0));
    let counted = Arc::clone(&answered);
    let slept = sleeps_while(&wait, move || {
        if counted.load(Ordering::SeqCst) == 0 {
            assert!(other.begins());
            assert!(other.ends());
            drop(other.leaves_when_dropped());
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    assert_eq!(answered.load(Ordering::SeqCst), 1);
    assert_eq!(slept, SignedDuration::from_hours(1));
    assert_eq!(calls.0.lock().works, Some(wait.number));
}

#[test]
fn a_cancelled_call_stops_sleeping_within_one_look_and_is_not_to_be_answered() {
    let calls = Calls::default();
    let wait = arrives(&calls, 1, WRITES);
    let other = arrives(&calls, 2, WRITES);
    assert!(wait.begins());
    let cancelling = calls.clone();
    let slept = sleeps_while(&wait, move || cancelling.cancel(&json!(1)));
    assert_eq!(slept, LOOKS_WHETHER_IT_WAS_TOLD_EVERY);
    assert!(wait.is_cancelled());
    assert!(!wait.ends(), "a cancelled call gets no reply");
    assert!(!other.is_cancelled());
}

#[test]
fn a_call_cancelled_before_its_turn_never_begins() {
    let calls = Calls::default();
    let works = arrives(&calls, 1, WRITES);
    assert!(works.begins());
    let queued = arrives(&calls, 2, WRITES);
    calls.cancel(&json!(2));
    assert!(!queued.begins());
}

#[test]
fn a_cancel_that_comes_after_the_answer_changes_nothing() {
    let calls = Calls::default();
    let call = arrives(&calls, 1, WRITES);
    assert!(call.begins());
    assert!(call.ends());
    calls.cancel(&json!(1));
    assert!(!call.is_cancelled());
}

#[test]
fn a_submit_has_earlier_writers_answer_now_and_begins_once_they_are_over() {
    let calls = Calls::default();
    let wait = arrives(&calls, 1, WRITES);
    assert!(wait.begins());
    let submit = arrives(&calls, 2, SUBMITS);
    assert!(wait.waits_no_longer());
    wait.lets_others_work_during(|| {
        assert_eq!(next(&calls), None, "the writer is not over");
    });
    assert!(wait.ends(), "a hurried call is still answered");
    drop(wait.leaves_when_dropped());
    assert_eq!(next(&calls), Some(submit.number));
}

#[test]
fn during_a_submit_a_call_that_reads_begins_and_one_that_writes_waits_for_the_end() {
    let calls = Calls::default();
    let submit = arrives(&calls, 1, SUBMITS);
    assert!(submit.begins());
    let writes = arrives(&calls, 2, WRITES);
    assert!(!writes.waits_no_longer(), "only earlier calls are hurried");
    assert_eq!(next(&calls), None);
    let reads = arrives(&calls, 3, READS);
    assert_eq!(next(&calls), Some(reads.number));
    drop(reads.leaves_when_dropped());
    drop(submit.leaves_when_dropped());
    assert_eq!(next(&calls), Some(writes.number));
}

#[test]
fn a_submit_does_not_wait_for_a_call_that_only_reads() {
    let calls = Calls::default();
    let reads = arrives(&calls, 1, READS);
    assert!(reads.begins());
    let submit = arrives(&calls, 2, SUBMITS);
    assert!(!reads.waits_no_longer());
    reads.lets_others_work_during(|| assert_eq!(next(&calls), Some(submit.number)));
}

#[test]
fn a_submit_that_has_recorded_its_outcome_and_only_waits_lets_calls_that_wait_begin() {
    let calls = Calls::default();
    let submit = arrives(&calls, 1, SUBMITS);
    assert!(submit.begins());
    let writes = arrives(&calls, 2, WRITES);
    submit.lets_others_work_during(|| assert_eq!(next(&calls), None));
    submit.lets_calls_that_wait_begin();
    submit.lets_others_work_during(|| assert_eq!(next(&calls), Some(writes.number)));
}
