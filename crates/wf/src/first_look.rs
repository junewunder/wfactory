pub(crate) mod content;
mod looked_in;
mod reached;
pub(crate) mod record;
pub(crate) mod work_tree;

use std::path::{Path, PathBuf};

use anyhow::Context;
use tracker::{FirstLooks, Looked};

use crate::commands::{DATABASE_FILE, open_store_reporting_moves};
use crate::hand::Hand;
use crate::hook::{Answer, App, Event, Handler, Moment, StartedBy};
use crate::opened::{Opened, in_turn_with_this_hooks_other_threads};

use content::Listed;
use looked_in::LookedIn;
use record::Record;
pub use work_tree::{WorkTree, holding as work_tree_holding};

pub const HANDLER: Handler = Handler::WithoutStore(look_first);

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum ChangedBefore {
    No,
    AndUntouchedSince,
    AndSince,
    NotKnown,
}

pub(crate) fn look_first(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let Some(opened) = Opened::by_a_hook(event) else {
        return Ok(Answer::Nothing);
    };
    let is_too_late = match &event.moment {
        Moment::SessionStarts(_) | Moment::BeforeTool(_) => false,
        Moment::AfterTool { call, .. } if event.app.shell_command(call).is_some() => true,
        _ => return Ok(Answer::Nothing),
    };
    let nothing_done_yet = event.moment == Moment::SessionStarts(StartedBy::New);
    let Some(mut looked_in) = LookedIn::of(hand.state_dir(), event, nothing_done_yet, hand.now())?
    else {
        return Ok(Answer::Nothing);
    };
    let mut new_here = Vec::new();
    for tree in reached::trees(event, looked_in.repository()) {
        if looked_in.is_first_in(&tree)? {
            new_here.push(tree);
        }
    }
    for tree in &new_here {
        if is_too_late {
            tracing::info!(name: "first_look.too_late", work_tree = tree.top, "first_look.too_late");
            continue;
        }
        let at = hand.now();
        let head = tree.head()?;
        let found = content::uncommitted_in(tree, Listed::UntrackedFolders)?;
        let may_miss_some = tree.index_or_head_is_written_since(looked_in.since())?;
        looked_in.set_aside(&Looked {
            work_tree: tree.top.clone(),
            head,
            found,
            may_miss_some,
            at,
        })?;
    }
    let set_aside = looked_in.looks_set_aside();
    if !set_aside.is_empty() {
        keep(set_aside, opened, hand)?;
    }
    Ok(Answer::Nothing)
}

fn keep(set_aside: Vec<PathBuf>, opened: Opened, hand: &Hand<'_, ()>) -> anyhow::Result<()> {
    in_turn_with_this_hooks_other_threads(|| {
        let mut store = open_store_reporting_moves(hand.state_dir(), hand.now())?;
        let session = opened.recorded_in(&mut store, hand.root().ok(), hand.now())?;
        for file in set_aside {
            FirstLooks::new(&mut store).keep_the_first(session, &looked_in::read(&file)?)?;
            std::fs::remove_file(&file)
                .with_context(|| format!("cannot remove {}", file.display()))?;
        }
        Ok(())
    })
}

pub fn changed_before<S>(
    hand: &Hand<'_, S>,
    app: App,
    session: &str,
    path: &Path,
) -> anyhow::Result<ChangedBefore> {
    let told = changed_before_each(hand, app, session, std::slice::from_ref(&path))?;
    Ok(told.first().copied().unwrap_or(ChangedBefore::NotKnown))
}

pub fn changed_before_each<S, P: AsRef<Path>>(
    hand: &Hand<'_, S>,
    app: App,
    session: &str,
    paths: &[P],
) -> anyhow::Result<Vec<ChangedBefore>> {
    ask_the_records(
        hand,
        (app, session),
        paths,
        ChangedBefore::NotKnown,
        |record, places| record.answers(places),
    )
}

pub fn was_changed_when_the_session_began<S, P: AsRef<Path>>(
    hand: &Hand<'_, S>,
    app: App,
    session: &str,
    paths: &[P],
) -> anyhow::Result<Vec<bool>> {
    ask_the_records(hand, (app, session), paths, false, |record, places| {
        Ok(places
            .iter()
            .map(|place| record.found_changed(place))
            .collect())
    })
}

fn ask_the_records<S, P: AsRef<Path>, T: Clone>(
    hand: &Hand<'_, S>,
    (app, session): (App, &str),
    paths: &[P],
    where_none_is_kept: T,
    ask: impl Fn(&Record<'_>, &[PathBuf]) -> anyhow::Result<Vec<T>>,
) -> anyhow::Result<Vec<T>> {
    let mut told = vec![where_none_is_kept; paths.len()];
    let mut trees: Vec<(WorkTree, Vec<(usize, PathBuf)>)> = Vec::new();
    for (nth, path) in paths.iter().enumerate() {
        let path = path.as_ref();
        anyhow::ensure!(
            path.is_absolute(),
            "{} is a relative path, and a hook does not run in its session's folder: join it to the event's folder first",
            path.display()
        );
        let Some((tree, place)) = work_tree::holding(path) else {
            continue;
        };
        match trees.iter_mut().find(|(known, _)| *known == tree) {
            Some((_, places)) => places.push((nth, place)),
            None => trees.push((tree, vec![(nth, place)])),
        }
    }
    if trees.is_empty() || !hand.state_dir().join(DATABASE_FILE).exists() {
        return Ok(told);
    }
    let store = open_store_reporting_moves(hand.state_dir(), hand.now())?;
    let sql = store.sql()?;
    for (tree, places) in trees {
        let Some(look) = tracker::first_look(sql, &app.to_string(), session, &tree.top)? else {
            continue;
        };
        let found = tracker::found_changed(sql, look.id)?;
        let (order, places): (Vec<usize>, Vec<PathBuf>) = places.into_iter().unzip();
        let answers = ask(&Record::new(&tree, look, found), &places)?;
        for (nth, answer) in order.into_iter().zip(answers) {
            told[nth] = answer;
        }
    }
    Ok(told)
}

pub fn anything_was_changed_before<S>(
    hand: &Hand<'_, S>,
    app: App,
    session: &str,
) -> anyhow::Result<bool> {
    if !hand.state_dir().join(DATABASE_FILE).exists() {
        return Ok(false);
    }
    let store = open_store_reporting_moves(hand.state_dir(), hand.now())?;
    Ok(tracker::found_any_changed(
        store.sql()?,
        &app.to_string(),
        session,
    )?)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use jiff::Timestamp;
    use lane::{Gh, SessionIds, VirtualClock};
    use serde_json::json;
    use tracker::Looked;

    use super::keep;
    use super::looked_in::LookedIn;
    use super::work_tree::WorkTree;
    use crate::commands::{DATABASE_FILE, open_store};
    use crate::hand::{DefaultBranch, Hand};
    use crate::hook::{App, Event};
    use crate::mcp::ToolsOffered;
    use crate::opened::{Opened, WAITS_FOR_THE_STORE, in_turn_with_this_hooks_other_threads};
    use crate::output::Output;

    const SESSION: &str = "s1";
    const TREE: &str = "/repo";
    const LONGER_THAN_A_TEST_TAKES: Duration = Duration::from_secs(60);

    fn now() -> Timestamp {
        Timestamp::from_second(1_800_000_000).unwrap()
    }

    fn hand(state_dir: &Path) -> Hand<'_, ()> {
        Hand {
            store: (),
            state_dir,
            clock: &now,
            root: None,
            gh: Gh::on(VirtualClock::new(now())),
            scopes: None,
            owner_checks: Vec::new(),
            checks_by_eye: Vec::new(),
            deciding_files: None,
            issue_queues: Vec::new(),
            default_branch: DefaultBranch::default(),
            starts: Default::default(),
            memory_reserve: jobs::DEFAULT_MEMORY_RESERVE,
            slot_limits: Default::default(),
            runs_checks_with: None,
            offers: ToolsOffered::default(),
            answer_by: None,
            guards: Vec::new(),
            owner_jobs: Vec::new(),
            default_worker: None,
            stack_gates: Vec::new(),
            out: Output::of(false),
        }
    }

    #[test]
    fn a_hooks_thread_that_writes_for_longer_than_the_wait_for_the_store_keeps_no_other_from_it() {
        let state = tempfile::tempdir().unwrap();
        let state = state.path();
        drop(open_store(state, now()).unwrap());
        let started = json!({
            "hook_event_name": "SessionStart",
            "session_id": SESSION,
            "cwd": TREE,
            "source": "startup",
        });
        let started = started.to_string();
        let event = Arc::new(Event::read(App::ClaudeCode, started.as_bytes(), None).unwrap());
        let ids =
            SessionIds::of(|name| (name == lane::CLAUDE_SESSION_VAR).then(|| SESSION.to_owned()));
        let opened = Opened::by_a_server(&ids, Path::new(TREE)).unwrap();
        let mut looked_in = LookedIn::of(state, &event, true, now()).unwrap().unwrap();
        let tree = WorkTree {
            top: TREE.to_owned(),
            repository: format!("{TREE}/.git"),
        };
        assert!(looked_in.is_first_in(&tree).unwrap());
        looked_in
            .set_aside(&Looked {
                work_tree: TREE.to_owned(),
                head: None,
                found: Vec::new(),
                may_miss_some: false,
                at: now(),
            })
            .unwrap();
        let set_aside = looked_in.looks_set_aside();
        let beside = opened.clone();
        let (recording, looking) = in_turn_with_this_hooks_other_threads(|| {
            let writes = rusqlite::Connection::open(state.join(DATABASE_FILE)).unwrap();
            writes.execute_batch("BEGIN IMMEDIATE").unwrap();
            let recording = opened.record_beside(&event, None, state, now()).unwrap();
            let state = state.to_path_buf();
            let looking = std::thread::spawn(move || {
                os::busy_for_at_most(WAITS_FOR_THE_STORE, || {
                    keep(set_aside, beside, &hand(&state))
                })
            });
            std::thread::sleep(WAITS_FOR_THE_STORE * 2);
            writes.execute_batch("COMMIT").unwrap();
            (recording, looking)
        });
        looking.join().unwrap().unwrap();
        assert!(recording.within(LONGER_THAN_A_TEST_TAKES).is_some());
        let store = open_store(state, now()).unwrap();
        let app = App::ClaudeCode.to_string();
        let kept = tracker::first_look(store.sql().unwrap(), &app, SESSION, TREE).unwrap();
        assert!(kept.is_some());
    }
}
