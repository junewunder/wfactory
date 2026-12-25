use std::path::Path;

use wf::guard::{KeptRefusals, REFUSALS_DIR, forget_refusals, kept_refusals};

use super::{Goes, Held, Place};

pub const REFUSED_CALLS: Place = Place {
    name: "refused-calls",
    path: REFUSALS_DIR,
    holds: "the calls a guard refused to a session someone opened, with their commands and the codes that let them through",
    typed_by_a_person: false,
    count,
    remove,
};

fn held(kept: &KeptRefusals) -> anyhow::Result<Option<Held>> {
    Held::of_file(&kept.file, vec![kept.session.clone()], None)
}

fn count(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    let kept = kept_refusals(state_dir)?;
    kept.iter()
        .filter_map(|kept| held(kept).transpose())
        .collect()
}

fn remove(state_dir: &Path, goes: &Goes<'_>) -> anyhow::Result<()> {
    forget_refusals(state_dir, |kept| {
        Ok(held(kept)?.is_some_and(|held| goes(&held)))
    })
}
