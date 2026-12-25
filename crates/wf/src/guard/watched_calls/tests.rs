use super::*;
use crate::hook::{App, Ended};

fn event(id: Option<&str>, command: &str, ended: Option<Ended>) -> Event {
    let call = Call {
        id: id.map(str::to_owned),
        ..App::ClaudeCode.call_that_runs(command)
    };
    Event {
        app: App::ClaudeCode,
        session: String::from("s1"),
        subagent: None,
        folder: "/repo".into(),
        step: None,
        permission_mode: None,
        moment: match ended {
            Some(ended) => Moment::AfterTool { call, ended },
            None => Moment::BeforeTool(call),
        },
    }
}

#[test]
fn a_call_ends_by_its_id_or_else_by_its_words_and_only_once() {
    let dir = tempfile::tempdir().unwrap();
    let now = crate::now();
    let fails = || Some(Ended::Failed(String::from("Exit code 1")));
    let ended = |id, command| {
        ended_under_the_lock(&event(id, command, fails()), dir.path(), now)
            .unwrap()
            .map(|(watched, _)| watched)
    };
    for (watched, id, command) in [
        ("one", Some("t1"), "fold"),
        ("two", Some("t2"), "fold"),
        ("three", None, "cut"),
    ] {
        begins(watched, &event(id, command, None), dir.path(), now);
    }
    assert_eq!(ended(Some("t9"), "fold"), None);
    assert_eq!(ended(Some("t2"), "fold").as_deref(), Some("two"));
    assert_eq!(ended(Some("t2"), "fold"), None);
    assert_eq!(ended(None, "cut").as_deref(), Some("three"));
    assert!(has_any(dir.path(), "s1"));
    assert_eq!(ended(Some("t1"), "fold").as_deref(), Some("one"));
    assert!(!has_any(dir.path(), "s1"));
}
