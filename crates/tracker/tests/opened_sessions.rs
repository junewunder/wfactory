#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use machines::opened_session::State;
use os::Process;
use store::Store;
use tracker::{
    OpenedSession, OpenedSessions, Reached, ReachedBy, SEEN_WRITTEN_EVERY, SILENT_AFTER, ServerWas,
    opened_session, opened_sessions,
};
use uuid::Uuid;

const APP: Process = Process {
    pid: 4_000,
    started: 7,
};
const ITS_NEXT_PROCESS: Process = Process {
    pid: 4_001,
    started: 9,
};

struct World {
    _dir: tempfile::TempDir,
    store: Store,
}

fn at(after: SignedDuration) -> Timestamp {
    Timestamp::from_second(1_800_000_000).unwrap() + after
}

fn secs(secs: i64) -> Timestamp {
    at(SignedDuration::from_secs(secs))
}

fn reached(session: &str, by: ReachedBy, process: Option<Process>) -> Reached<'_> {
    Reached {
        app: "claude-code",
        session,
        thread: Some("thread"),
        checkout: Path::new("/repo"),
        process,
        by,
    }
}

impl World {
    fn new() -> World {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db"), Uuid::from_u128(1)).unwrap();
        World { _dir: dir, store }
    }

    fn sessions(&mut self) -> OpenedSessions<'_> {
        OpenedSessions::new(&mut self.store)
    }

    fn hook(&mut self, session: &str, process: Process, now: Timestamp) -> OpenedSession {
        self.sessions()
            .hook_ran(&reached(session, ReachedBy::Hooks, Some(process)), now)
            .unwrap()
    }

    fn server(
        &mut self,
        was: ServerWas,
        session: &str,
        process: Process,
        now: Timestamp,
    ) -> Option<OpenedSession> {
        self.sessions()
            .server_was(was, &reached(session, ReachedBy::Tools, Some(process)), now)
            .unwrap()
    }

    fn of(&self, session: &str) -> OpenedSession {
        opened_session(self.store.sql().unwrap(), "claude-code", session)
            .unwrap()
            .unwrap()
    }

    fn count(&self) -> usize {
        opened_sessions(self.store.sql().unwrap()).unwrap().len()
    }
}

#[test]
fn whichever_comes_first_makes_the_record_and_the_other_finds_it() {
    let mut hook_first = World::new();
    let made = hook_first.hook("a", APP, secs(0));
    let found = hook_first
        .server(ServerWas::Started, "a", APP, secs(1))
        .unwrap();
    let mut server_first = World::new();
    let made_by_the_server = server_first
        .server(ServerWas::Started, "a", APP, secs(0))
        .unwrap();
    let found_by_the_hook = server_first.hook("a", APP, secs(1));
    assert_eq!(made.reached_by, ReachedBy::Hooks);
    assert_eq!(made_by_the_server.reached_by, ReachedBy::Tools);
    for (world, made, found) in [
        (&hook_first, made, found),
        (&server_first, made_by_the_server, found_by_the_hook),
    ] {
        assert_eq!(world.count(), 1);
        let both = OpenedSession {
            reached_by: ReachedBy::Both,
            ..made
        };
        assert_eq!(found, both);
        assert_eq!(both.started_at, secs(0));
        assert_eq!(both.thread.as_deref(), Some("thread"));
        assert_eq!(both.state, State::Open);
    }
}

#[test]
fn last_seen_is_written_at_most_once_a_minute() {
    let mut world = World::new();
    world.hook("a", APP, secs(0));
    world.server(ServerWas::Started, "a", APP, secs(59));
    assert_eq!(world.of("a").seen_at, secs(0));
    let later = at(SEEN_WRITTEN_EVERY);
    world.hook("a", APP, later);
    assert_eq!(world.of("a").seen_at, later);
    assert_eq!(world.of("a").started_at, secs(0));
}

#[test]
fn a_conversation_resumed_in_another_process_is_the_same_session_opened_again() {
    let mut world = World::new();
    let first = world.hook("a", APP, secs(0));
    world.sessions().end("claude-code", "a", secs(5)).unwrap();
    let ended = world.of("a");
    assert_eq!((ended.state, ended.ended_at), (State::Ended, Some(secs(5))));
    let again = world
        .server(ServerWas::Started, "a", ITS_NEXT_PROCESS, secs(90))
        .unwrap();
    assert_eq!((again.id, again.state), (first.id, State::Open));
    assert_eq!(
        (again.ended_at, again.process),
        (None, Some(ITS_NEXT_PROCESS))
    );
    assert_eq!(world.of("a"), again);
    let moves: Vec<String> = world
        .store
        .transitions("opened_session", first.id.0)
        .unwrap()
        .into_iter()
        .map(|moved| moved.event)
        .collect();
    assert_eq!(moves, ["end", "return"]);
}

#[test]
fn a_session_resumed_in_another_work_tree_is_on_record_there_whichever_reaches_it_first() {
    let elsewhere = Path::new("/repo-worktree");
    let resumed = |by, process| Reached {
        checkout: elsewhere,
        ..reached("a", by, Some(process))
    };
    for ended in [true, false] {
        for by in [ReachedBy::Hooks, ReachedBy::Tools] {
            let mut world = World::new();
            let first = world.hook("a", APP, secs(0));
            assert_eq!(first.checkout, Path::new("/repo"));
            if ended {
                world.sessions().end("claude-code", "a", secs(5)).unwrap();
            }
            let reached = resumed(by, ITS_NEXT_PROCESS);
            if by == ReachedBy::Hooks {
                world.sessions().hook_ran(&reached, secs(9)).unwrap();
            } else {
                world
                    .sessions()
                    .server_was(ServerWas::Started, &reached, secs(9))
                    .unwrap();
            }
            let found = world.of("a");
            assert_eq!((found.id, found.state), (first.id, State::Open));
            assert_eq!(found.checkout, elsewhere, "ended: {ended}, by {by}");
        }
    }
}

#[test]
fn a_server_that_outlives_a_move_to_another_work_tree_does_not_take_the_session_back() {
    let mut world = World::new();
    world.server(ServerWas::Started, "a", APP, secs(0));
    let moved = Reached {
        checkout: Path::new("/repo-worktree"),
        ..reached("a", ReachedBy::Hooks, Some(APP))
    };
    world.sessions().hook_ran(&moved, secs(1)).unwrap();
    world.server(ServerWas::Called, "a", APP, secs(90));
    assert_eq!(world.of("a").checkout, Path::new("/repo-worktree"));
}

#[test]
fn calls_of_a_server_that_outlives_a_cleared_session_count_for_the_session_that_followed() {
    let mut world = World::new();
    let cleared = world.server(ServerWas::Started, "a", APP, secs(0)).unwrap();
    world.hook("a", APP, secs(1));
    world.sessions().end("claude-code", "a", secs(2)).unwrap();
    assert_eq!(world.server(ServerWas::Called, "a", APP, secs(3)), None);
    let next = world.hook("b", APP, secs(4));
    assert_ne!(next.id, cleared.id);
    let called = world.server(ServerWas::Called, "a", APP, secs(5)).unwrap();
    assert_eq!((called.id, called.reached_by), (next.id, ReachedBy::Both));
    assert_eq!(called.thread, cleared.thread);
    let replaced = world.server(ServerWas::Started, "a", APP, secs(6)).unwrap();
    assert_eq!(replaced.id, next.id);
    assert_eq!(world.of("a").state, State::Ended);
    assert_eq!(world.count(), 2);
}

#[test]
fn a_servers_end_ends_only_a_session_no_hook_can_tell_the_end_of() {
    let mut world = World::new();
    world.server(ServerWas::Started, "tools", APP, secs(0));
    world.server(ServerWas::Started, "both", ITS_NEXT_PROCESS, secs(0));
    world.hook("both", ITS_NEXT_PROCESS, secs(1));
    for session in ["tools", "both", "never recorded"] {
        world
            .sessions()
            .server_left("claude-code", session, secs(2))
            .unwrap();
    }
    assert_eq!(world.of("tools").state, State::Ended);
    assert_eq!(world.of("both").state, State::Open);
    assert_eq!(world.count(), 2);
}

#[test]
fn only_a_silent_session_whose_process_is_gone_is_unknown_and_it_can_be_heard_again() {
    let mut world = World::new();
    let silent = world.hook("gone", APP, secs(0));
    world.hook("still runs", ITS_NEXT_PROCESS, secs(0));
    world
        .sessions()
        .hook_ran(&reached("no process", ReachedBy::Hooks, None), secs(0))
        .unwrap();
    let runs = |process: &Process| *process != APP;
    let just_before = at(SILENT_AFTER - SignedDuration::from_secs(1));
    let given_up = |world: &mut World, now| -> Vec<String> {
        world
            .sessions()
            .give_up_the_gone(runs, now)
            .unwrap()
            .into_iter()
            .map(|gone| gone.session)
            .collect()
    };
    assert_eq!(given_up(&mut world, just_before), Vec::<String>::new());
    assert_eq!(given_up(&mut world, at(SILENT_AFTER)), ["gone"]);
    assert_eq!(given_up(&mut world, at(SILENT_AFTER)), Vec::<String>::new());
    let unknown = world.of("gone");
    assert_eq!((unknown.state, unknown.ended_at), (State::Unknown, None));
    assert_eq!(world.of("still runs").state, State::Open);
    assert_eq!(world.of("no process").state, State::Open);
    let heard = world.hook("gone", ITS_NEXT_PROCESS, secs(600));
    assert_eq!((heard.id, heard.state), (silent.id, State::Open));
}

#[test]
fn a_record_keeps_the_session_it_is_of() {
    let mut world = World::new();
    world.hook("a", APP, secs(0));
    let refused = world
        .store
        .sql()
        .unwrap()
        .execute("UPDATE opened_session SET session = 'b'", [])
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("a session with another id is a new row"),
        "{refused}"
    );
}
