use std::path::Path;

use store::Store;
use tracker::{OpenedSession, opened_session, sessions_held_open};

use crate::note::Session;

pub struct OpenSessions {
    store: Store,
    open: Vec<OpenedSession>,
}

impl OpenSessions {
    pub fn read(state_dir: &Path) -> anyhow::Result<Option<OpenSessions>> {
        let store = state_dir.join(wf::DATABASE_FILE);
        if !store.exists() {
            return Ok(None);
        }
        let store = Store::open_to_read(&store)?;
        let mut open = sessions_held_open(store.sql()?)?;
        open.retain(|opened| opened.process.is_none_or(|process| process.still_runs()));
        Ok(Some(OpenSessions { store, open }))
    }

    pub fn beside(&self, session: &Session) -> anyhow::Result<Vec<Session>> {
        let own = self.first_of_the_family_of(session)?;
        let mut beside = Vec::new();
        for opened in &self.open {
            let other = Session {
                app: opened.app.clone(),
                id: opened.session.clone(),
            };
            if self.first_of_the_family_of(&other)? != own {
                beside.push(other);
            }
        }
        Ok(beside)
    }

    pub fn first_of_the_family_of(&self, session: &Session) -> anyhow::Result<String> {
        let mut family = vec![session.id.clone()];
        let mut parent = self.parent_of(session)?;
        while let Some(id) = parent.filter(|id| !family.contains(id)) {
            parent = self.parent_of(&Session {
                app: session.app.clone(),
                id: id.clone(),
            })?;
            family.push(id);
        }
        Ok(family.pop().unwrap_or_default())
    }

    fn parent_of(&self, session: &Session) -> anyhow::Result<Option<String>> {
        let mut open = self.open.iter();
        if let Some(opened) = open.find(|opened| opened.session == session.id) {
            return Ok(opened.parent.clone());
        }
        let ended = opened_session(self.store.sql()?, &session.app, &session.id)?;
        Ok(ended.and_then(|ended| ended.parent))
    }
}
