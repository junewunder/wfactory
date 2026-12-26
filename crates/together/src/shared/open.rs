use std::path::Path;

use store::Store;
use tracker::OpenedSession;

use crate::note::Session;

pub fn others_open_beside(state_dir: &Path, session: &Session) -> anyhow::Result<Vec<Session>> {
    let store = state_dir.join(wf::DATABASE_FILE);
    if !store.exists() {
        return Ok(Vec::new());
    }
    let mut open = tracker::sessions_held_open(Store::open_to_read(&store)?.sql()?)?;
    open.retain(|opened| opened.process.is_none_or(|process| process.still_runs()));
    let own = first_of_its_family(&session.id, &open);
    Ok(open
        .iter()
        .filter(|opened| first_of_its_family(&opened.session, &open) != own)
        .map(|opened| Session {
            app: opened.app.clone(),
            id: opened.session.clone(),
        })
        .collect())
}

fn first_of_its_family<'a>(session: &'a str, open: &'a [OpenedSession]) -> &'a str {
    let mut first = session;
    for _ in open {
        let known = open.iter().find(|opened| opened.session == first);
        match known.and_then(|opened| opened.parent.as_deref()) {
            Some(parent) => first = parent,
            None => break,
        }
    }
    first
}
