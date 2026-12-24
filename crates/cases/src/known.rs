use std::path::Path;

use anyhow::{Context, bail};
use lane::KeptTexts;

use crate::asked::RecordedAnswer;
use crate::manifest::Manifest;
use crate::materialize::CASES_DIR;
use crate::referred::Referred;
use crate::split::Use;

pub fn known_title(root: &Path, id: &str) -> anyhow::Result<String> {
    let mut known = Manifest::read_all(root)?;
    if let Some(manifest) = known.remove(id) {
        return Ok(manifest.title);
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

pub fn refuse_held_out(root: &Path, id: &str, purpose: Use) -> anyhow::Result<()> {
    Manifest::open(root, id, purpose).map(drop)
}

pub fn recorded_answer(
    root: &Path,
    id: &str,
    purpose: Use,
) -> anyhow::Result<Option<RecordedAnswer>> {
    Manifest::open(root, id, purpose).map(|manifest| manifest.recorded_answer)
}

pub fn kept_texts(root: &Path, id: &str, purpose: Use) -> anyhow::Result<Option<KeptTexts>> {
    let manifest = Manifest::open(root, id, purpose)?;
    Ok(manifest.referred().map(Referred::texts))
}

pub fn trial_gate(root: &Path, id: &str, purpose: Use) -> anyhow::Result<Option<Vec<String>>> {
    let manifest = Manifest::open(root, id, purpose)?;
    let Some(synthetic) = manifest.synthetic() else {
        return Ok(None);
    };
    synthetic
        .gate()
        .filter(|gate| gate.first().is_some_and(|program| !program.is_empty()))
        .map(|gate| Some(gate.to_vec()))
        .with_context(|| {
            format!(
                "{} ({id}) is synthetic and its file names no command as its gate, so nothing could tell a trial's worker that its candidate is ready: add gate, a list of words run at the top of the work tree, such as gate = [\"sh\", \"tests/ready.sh\"]",
                manifest.title
            )
        })
}

pub fn sealed_paths(root: &Path, id: &str, purpose: Use) -> anyhow::Result<Vec<String>> {
    Manifest::open(root, id, purpose).map(|manifest| {
        manifest
            .sealed_check
            .map(|check| check.files)
            .unwrap_or_default()
    })
}
