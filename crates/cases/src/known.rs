use std::path::Path;

use anyhow::bail;

use crate::manifest::Manifest;
use crate::materialize::CASES_DIR;

pub fn refuse_unknown(root: &Path, id: &str) -> anyhow::Result<()> {
    let known = Manifest::read_all(root)?;
    if known.contains_key(id) {
        return Ok(());
    }
    if known.is_empty() {
        bail!(
            "there is no case {id:?}, and {CASES_DIR}/ describes none: add {CASES_DIR}/<id>.toml"
        );
    }
    let listed: Vec<String> = known
        .iter()
        .map(|(id, manifest)| format!("{} ({id})", manifest.title))
        .collect();
    bail!(
        "there is no case {id:?}: name one of these by the id in brackets: {}",
        listed.join(", ")
    )
}
