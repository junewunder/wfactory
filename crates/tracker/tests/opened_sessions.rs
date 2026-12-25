#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use jiff::{SignedDuration, Timestamp};
use machines::opened_session::State;
use os::Process;
use store::Store;
use tracker::{
    Identity, OpenedSession, OpenedSessions, Reached, ReachedBy, SEEN_WRITTEN_EVERY, SILENT_AFTER,
    ServerWas, opened_session, opened_sessions, other_session_running_in_its_thread,
    session_that_started,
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
        parent: None,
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

fn started_by(world: &World, of: &Reached<'_>, above: &[Process], ids: &[&str]) -> Option<String> {
    let launched_by: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
    session_that_started(
        world.store.sql().unwrap(),
        &of.identity(),
        above,
        &launched_by,
    )
    .unwrap()
}

#[test]
fn the_nearest_recorded_process_above_a_session_in_its_thread_started_it() {
    let mut world = World::new();
    world.hook("cleared", APP, secs(0));
    world
        .sessions()
        .end("claude-code", "cleared", secs(1))
        .unwrap();
    world.hook("root", APP, secs(1));
    let child = reached("child", ReachedBy::Tools, Some(ITS_NEXT_PROCESS));
    let root = started_by(&world, &child, &[APP], &["child"]);
    assert_eq!(root.as_deref(), Some("root"));

    let recorded = Reached {
        parent: root.as_deref(),
        ..child
    };
    world.sessions().hook_ran(&recorded, secs(2)).unwrap();
    let grandchild = Process {
        pid: 4_002,
        started: 11,
    };
    let below = reached("grandchild", ReachedBy::Tools, Some(grandchild));
    assert_eq!(
        started_by(&world, &below, &[ITS_NEXT_PROCESS, APP], &[]).as_deref(),
        Some("child")
    );
    let of_another_thread = Reached {
        thread: Some("another"),
        ..below
    };
    assert_eq!(started_by(&world, &of_another_thread, &[APP], &[]), None);
}

#[test]
fn a_child_stays_one_once_its_parent_is_gone_and_when_it_is_cleared_but_not_when_resumed_elsewhere()
{
    let mut world = World::new();
    let child = Reached {
        parent: Some("root"),
        ..reached("child", ReachedBy::Hooks, Some(APP))
    };
    world.sessions().hook_ran(&child, secs(0)).unwrap();
    world.server(ServerWas::Started, "child", APP, secs(1));
    assert_eq!(world.of("child").parent.as_deref(), Some("root"));
    for session in ["child", "after the clear"] {
        let again = reached(session, ReachedBy::Tools, Some(APP));
        assert_eq!(
            started_by(&world, &again, &[], &[]).as_deref(),
            Some("root")
        );
    }
    world.hook("child", ITS_NEXT_PROCESS, secs(2));
    assert_eq!(world.of("child").parent, None);
}

#[test]
fn the_ids_an_app_lists_as_launching_a_session_count_without_the_sessions_own() {
    let mut world = World::new();
    world.hook("cleared", APP, secs(0));
    let own = reached("own", ReachedBy::Tools, Some(APP));
    assert_eq!(started_by(&world, &own, &[], &["own", "cleared"]), None);
    assert_eq!(
        started_by(&world, &own, &[], &["parent", "own"]).as_deref(),
        Some("parent")
    );
}

#[test]
fn a_session_running_beside_another_of_its_thread_is_told_from_one_that_follows_it() {
    let mut world = World::new();
    world.hook("first", APP, secs(0));
    let next = reached("next", ReachedBy::Tools, Some(ITS_NEXT_PROCESS));
    let same_process = Reached {
        process: Some(APP),
        ..next
    };
    let beside = |world: &World, of: &Reached<'_>, runs: bool| {
        other_session_running_in_its_thread(world.store.sql().unwrap(), of, |_| runs).unwrap()
    };
    assert_eq!(beside(&world, &next, true).as_deref(), Some("first"));
    assert_eq!(beside(&world, &next, false), None);
    assert_eq!(beside(&world, &same_process, true), None);
    world
        .sessions()
        .end("claude-code", "first", secs(1))
        .unwrap();
    assert_eq!(beside(&world, &next, true), None);

    let mut by_tools = World::new();
    by_tools.server(ServerWas::Started, "first", APP, secs(0));
    by_tools
        .sessions()
        .server_left("claude-code", "first", secs(1))
        .unwrap();
    assert_eq!(
        beside(&by_tools, &next, true).as_deref(),
        Some("first"),
        "only its server ended"
    );
}

#[test]
fn only_a_session_recorded_first_and_not_beside_another_counts_as_the_one_that_runs_already() {
    let beside = |world: &World, of: &Reached<'_>| {
        other_session_running_in_its_thread(world.store.sql().unwrap(), of, |_| true).unwrap()
    };
    let mut world = World::new();
    world.hook("first", APP, secs(0));
    world.hook("detached", ITS_NEXT_PROCESS, secs(1));
    let first = reached("first", ReachedBy::Tools, Some(APP));
    let detached = reached("detached", ReachedBy::Tools, Some(ITS_NEXT_PROCESS));
    let cleared = Reached {
        session: "after the clear",
        ..first
    };
    assert_eq!(beside(&world, &first), None);
    assert_eq!(beside(&world, &cleared), None);
    assert_eq!(beside(&world, &detached).as_deref(), Some("first"));

    let in_a_third_process = Some(Process {
        pid: 4_002,
        started: 11,
    });
    let resumed = Reached {
        process: in_a_third_process,
        ..first
    };
    let new = Reached {
        process: in_a_third_process,
        ..cleared
    };
    world
        .sessions()
        .end("claude-code", "first", secs(2))
        .unwrap();
    assert_eq!(beside(&world, &resumed), None);
    assert_eq!(
        beside(&world, &new),
        None,
        "what hooks alone recorded beside the first session is no root of the thread"
    );
    world.server(ServerWas::Started, "detached", ITS_NEXT_PROCESS, secs(3));
    assert_eq!(beside(&world, &new).as_deref(), Some("detached"));
}

#[test]
fn a_server_that_knows_no_session_is_a_child_only_below_a_recorded_one_of_its_thread() {
    let mut world = World::new();
    world.hook("root", APP, secs(0));
    let started = |world: &World, process: Process, thread: &str, above: &[Process]| {
        let of = Identity {
            session: None,
            thread: Some(thread),
            process: Some(process),
        };
        let launched_by = [String::from("not to be told from its own")];
        session_that_started(world.store.sql().unwrap(), &of, above, &launched_by).unwrap()
    };
    assert_eq!(
        started(&world, ITS_NEXT_PROCESS, "thread", &[APP]).as_deref(),
        Some("root")
    );
    assert_eq!(started(&world, ITS_NEXT_PROCESS, "another", &[APP]), None);
    assert_eq!(started(&world, ITS_NEXT_PROCESS, "thread", &[]), None);
    assert_eq!(started(&world, APP, "thread", &[]), None);
}
