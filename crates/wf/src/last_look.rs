use std::collections::BTreeMap;
use std::path::PathBuf;

use jiff::Timestamp;
use jobs::JobId;
use lane::{OwnerJobTag, SessionIds};
use machines::job::State as JobState;
use machines::opened_session::State;
use os::{Observed, Process};
use store::Store;
use tracker::{Content, FirstLook, LastLook, LastLooks, Left, LeftBy, LeftChanged, OpenedSession};

use crate::commands::{DATABASE_FILE, open_store};
use crate::first_look::ChangedBefore;
use crate::first_look::content::{self, Listed};
use crate::first_look::record::{Record, path_of};
use crate::first_look::work_tree::{Made, WorkTree};
use crate::hand::Hand;
use crate::hook::{Answer, App, Event, Handler, Moment};
use crate::opened::{Opened, WAITS_FOR_THE_STORE};

pub const HANDLER: Handler = Handler::WithoutStore(look_last);

#[derive(Debug, Clone)]
pub(crate) struct AskedBy {
    pub app: App,
    pub session: String,
    pub state_dir: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LeftHere {
    pub at: Timestamp,
    pub is_still_open: bool,
    pub as_it_left_them: Vec<PathBuf>,
    pub changed_since: Vec<PathBuf>,
    pub perhaps_older: Vec<PathBuf>,
    pub perhaps_older_and_changed_since: Vec<PathBuf>,
    pub commits_on_no_remote: usize,
    pub running_jobs: Vec<JobId>,
}

impl LeftHere {
    fn is_nothing(&self) -> bool {
        self.as_it_left_them.is_empty()
            && self.changed_since.is_empty()
            && self.perhaps_older.is_empty()
            && self.perhaps_older_and_changed_since.is_empty()
            && self.commits_on_no_remote == 0
            && self.running_jobs.is_empty()
    }
}

fn look_last(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let Some(opened) = Opened::by_a_hook(event) else {
        return Ok(Answer::Nothing);
    };
    if !matches!(event.moment, Moment::Stops { .. } | Moment::SessionEnds) {
        return Ok(Answer::Nothing);
    }
    let Some(tree) = WorkTree::around(&event.folder) else {
        return Ok(Answer::Nothing);
    };
    let at = hand.now();
    let head = tree.head()?;
    let found = content::uncommitted_in(&tree, Listed::EachFile)?;
    let mut store = open_store(hand.state_dir(), at)?.reporting_moves();
    let app = event.app.to_string();
    let session = match tracker::opened_session(store.sql()?, &app, &event.session)? {
        Some(known) => known,
        None if event.moment == Moment::SessionEnds => return Ok(Answer::Nothing),
        None => {
            opened.recorded_in(&mut store, hand.root().ok(), at)?;
            let recorded = tracker::opened_session(store.sql()?, &app, &event.session)?;
            let Some(recorded) = recorded else {
                return Ok(Answer::Nothing);
            };
            recorded
        }
    };
    let first = tracker::first_look(store.sql()?, &app, &event.session, &tree.top)?;
    let places: Vec<PathBuf> = found.iter().map(|found| path_of(&found.path)).collect();
    let by = left_by(&store, &tree, first.as_ref(), &places)?;
    let left = Left {
        work_tree: tree.top.clone(),
        head,
        changed: found
            .into_iter()
            .zip(by)
            .map(|(file, by)| LeftChanged { file, by })
            .collect(),
        jobs: running_jobs_of(&store, event, &session)?,
        at,
    };
    let anothers =
        tracker::last_look(store.sql()?, &tree.top)?.filter(|last| last.session != session.id);
    if let Some(anothers) = anothers
        && !leaves_files(&store, &tree, &left, &anothers)?
        && left.jobs.is_empty()
        && commits_on_no_remote(&tree, &session, first.as_ref(), left.head.as_deref(), at)? == 0
    {
        return Ok(Answer::Nothing);
    }
    LastLooks::new(&mut store).keep(session.id, &left)?;
    Ok(Answer::Nothing)
}

fn left_by(
    store: &Store,
    tree: &WorkTree,
    first: Option<&FirstLook>,
    places: &[PathBuf],
) -> anyhow::Result<Vec<LeftBy>> {
    let Some(first) = first else {
        return Ok(vec![LeftBy::NotKnown; places.len()]);
    };
    let found = tracker::found_changed(store.sql()?, first.id)?;
    let answers = Record::new(tree, first.clone(), found).answers(places)?;
    Ok(answers
        .into_iter()
        .map(|before| match before {
            ChangedBefore::No => LeftBy::ThatSession,
            ChangedBefore::AndUntouchedSince | ChangedBefore::AndSince => LeftBy::SomeoneBefore,
            ChangedBefore::NotKnown => LeftBy::NotKnown,
        })
        .collect())
}

fn running_jobs_of(
    store: &Store,
    event: &Event,
    session: &OpenedSession,
) -> anyhow::Result<Vec<JobId>> {
    let mut sessions = vec![event.session.clone()];
    if let Some(process) = session.process {
        sessions.extend(tracker::sessions_of_process(
            store.sql()?,
            &session.app,
            process,
        )?);
    }
    let ids = SessionIds {
        parent: session.parent.clone(),
        ..SessionIds::of(|name| std::env::var(name).ok())
    };
    let holders: Vec<String> = sessions
        .into_iter()
        .filter_map(|session| {
            ids.clone()
                .of_a_session_in(&event.app.to_string(), &session)
                .holder()
        })
        .collect();
    let started = jobs::jobs_tagged_from(store.sql()?, OwnerJobTag::PREFIX)?;
    Ok(started
        .into_iter()
        .filter(|job| {
            may_run(job.state)
                && job.launched_at >= session.started_at
                && job
                    .tag
                    .as_deref()
                    .and_then(OwnerJobTag::parse)
                    .and_then(|tag| tag.holder)
                    .is_some_and(|holder| holders.contains(&holder))
        })
        .map(|job| job.id)
        .collect())
}

fn may_run(state: JobState) -> bool {
    use machines::Machine;
    !state.is_final() && state != JobState::Stopping
}

fn leaves_files(
    store: &Store,
    tree: &WorkTree,
    left: &Left,
    anothers: &LastLook,
) -> anyhow::Result<bool> {
    if left
        .changed
        .iter()
        .any(|changed| changed.by == LeftBy::ThatSession)
    {
        return Ok(true);
    }
    let not_known: Vec<PathBuf> = left
        .changed
        .iter()
        .filter(|changed| changed.by == LeftBy::NotKnown)
        .map(|changed| path_of(&changed.file.path))
        .collect();
    if not_known.is_empty() {
        return Ok(false);
    }
    let kept: BTreeMap<PathBuf, Content> = tracker::left_changed(store.sql()?, anothers.id)?
        .into_iter()
        .map(|changed| (path_of(&changed.file.path), changed.file.content))
        .collect();
    let on_record: Vec<_> = not_known
        .iter()
        .filter_map(|place| Some((place.as_path(), kept.get(place)?)))
        .collect();
    Ok(on_record.len() < not_known.len()
        || content::differ_since(tree, &on_record, anothers.looked_at)?.contains(&true))
}

fn commits_on_no_remote(
    tree: &WorkTree,
    session: &OpenedSession,
    first: Option<&FirstLook>,
    head: Option<&str>,
    until: Timestamp,
) -> anyhow::Result<usize> {
    tree.commits_on_no_remote(&Made {
        since: session.started_at,
        until,
        after: first.and_then(|first| first.head.as_deref()),
        head_then: head,
    })
}

pub(crate) fn left_here(
    asked_by: &AskedBy,
    folder: &std::path::Path,
    now: Timestamp,
) -> anyhow::Result<Option<LeftHere>> {
    let Some(tree) = WorkTree::around(folder) else {
        return Ok(None);
    };
    if !asked_by.state_dir.join(DATABASE_FILE).exists() {
        return Ok(None);
    }
    let read = os::busy_for_at_most(WAITS_FOR_THE_STORE, || {
        let store = open_store(&asked_by.state_dir, now)?.reporting_moves();
        Kept::of(&store, asked_by, &tree)
    })?;
    let Some(kept) = read else {
        return Ok(None);
    };
    let left = kept.still_so(&tree)?;
    Ok((!left.is_nothing()).then_some(left))
}

struct Kept {
    look: LastLook,
    session: OpenedSession,
    first: Option<FirstLook>,
    changed: Vec<LeftChanged>,
    jobs: Vec<jobs::Job>,
    is_still_open: bool,
}

impl Kept {
    fn of(store: &Store, asked_by: &AskedBy, tree: &WorkTree) -> anyhow::Result<Option<Kept>> {
        let sql = store.sql()?;
        let Some(look) = tracker::last_look(sql, &tree.top)? else {
            return Ok(None);
        };
        let Some(session) = tracker::opened_session_of(sql, look.session)? else {
            return Ok(None);
        };
        if session.app == asked_by.app.to_string() && session.session == asked_by.session {
            return Ok(None);
        }
        let jobs = tracker::left_jobs(sql, look.id)?
            .into_iter()
            .map(|job| jobs::load_job(sql, job))
            .collect::<Result<_, _>>()?;
        Ok(Some(Kept {
            first: tracker::first_look(sql, &session.app, &session.session, &tree.top)?,
            changed: tracker::left_changed(sql, look.id)?,
            jobs,
            is_still_open: is_still_open(&session, asked_by.app.session_process()),
            session,
            look,
        }))
    }

    fn still_so(self, tree: &WorkTree) -> anyhow::Result<LeftHere> {
        let mut left = LeftHere {
            at: self.look.looked_at,
            is_still_open: self.is_still_open,
            as_it_left_them: Vec::new(),
            changed_since: Vec::new(),
            perhaps_older: Vec::new(),
            perhaps_older_and_changed_since: Vec::new(),
            commits_on_no_remote: commits_on_no_remote(
                tree,
                &self.session,
                self.first.as_ref(),
                self.look.head.as_deref(),
                self.look.looked_at,
            )?,
            running_jobs: self
                .jobs
                .iter()
                .filter(|job| still_runs(job))
                .map(|job| job.id)
                .collect(),
        };
        let mut files: Vec<(PathBuf, LeftChanged)> = self
            .changed
            .into_iter()
            .filter(|changed| changed.by != LeftBy::SomeoneBefore)
            .map(|changed| (path_of(&changed.file.path), changed))
            .collect();
        if files.is_empty() {
            return Ok(left);
        }
        let uncommitted = tree.paths_uncommitted(Listed::EachFile)?;
        files.retain(|(place, _)| uncommitted.contains(place));
        let contents: Vec<_> = files
            .iter()
            .map(|(place, changed)| (place.as_path(), &changed.file.content))
            .collect();
        let differ = content::differ_since(tree, &contents, self.look.looked_at)?;
        for ((place, changed), differs) in files.into_iter().zip(differ) {
            match (changed.by, differs) {
                (LeftBy::ThatSession, false) => left.as_it_left_them.push(place),
                (LeftBy::ThatSession, true) => left.changed_since.push(place),
                (LeftBy::NotKnown, false) => left.perhaps_older.push(place),
                (LeftBy::NotKnown, true) => left.perhaps_older_and_changed_since.push(place),
                (LeftBy::SomeoneBefore, _) => {}
            }
        }
        Ok(left)
    }
}

fn is_still_open(session: &OpenedSession, own_process: Option<Process>) -> bool {
    session.state == State::Open
        && session
            .process
            .is_none_or(|process| own_process != Some(process) && process.still_runs())
}

fn still_runs(job: &jobs::Job) -> bool {
    may_run(job.state)
        && matches!(
            jobs::job_runner().map(|runner| job.observed_by(&*runner)),
            Ok(Observed::NotStarted | Observed::Starting | Observed::Running { .. })
        )
}
