use serde::Serialize;

use crate::commands::{Call, open_store};
use crate::output::Render;

pub(super) fn unchecked(call: Call<'_>) -> anyhow::Result<()> {
    let store = open_store(call.state_dir, call.now)?;
    let landed = lane::landed_unchecked(store.sql()?)?;
    let commits = landed.into_iter().map(|one| Commit {
        commit: one.commit,
        unit: one.unit.0,
        checked_at: one.checked_at,
    });
    call.out.show(&Unchecked {
        commits: commits.collect(),
    })
}

#[derive(Debug, Serialize)]
struct Unchecked {
    commits: Vec<Commit>,
}

#[derive(Debug, Serialize)]
struct Commit {
    commit: String,
    unit: i64,
    checked_at: String,
}

impl Render for Unchecked {
    fn human(&self) -> String {
        let ids: Vec<&str> = self.commits.iter().map(|one| one.commit.as_str()).collect();
        ids.join("\n")
    }
}
