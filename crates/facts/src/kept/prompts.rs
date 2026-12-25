use std::path::{Path, PathBuf};

use anyhow::Context;

use super::whose::Whose;
use super::{Goes, Held, Place, open};

pub const PROMPTS: Place = Place {
    name: "prompts",
    path: lane::PROMPTS_DIR,
    holds: "what a lane asked of each session of a unit: the unit's text, and what earlier sessions of the unit handed in",
    typed_by_a_person: true,
    count,
    remove,
};

fn prompts(state_dir: &Path) -> anyhow::Result<Vec<(PathBuf, Held)>> {
    let folder = state_dir.join(lane::PROMPTS_DIR);
    if !folder.try_exists()? {
        return Ok(Vec::new());
    }
    let whose = open(state_dir)?
        .map(|opened| Whose::read(&opened))
        .transpose()?;
    let cannot_list = || format!("cannot list {}", folder.display());
    let mut prompts = Vec::new();
    for entry in std::fs::read_dir(&folder).with_context(cannot_list)? {
        let path = entry.with_context(cannot_list)?.path();
        let unit = lane::unit_of_sent_prompt(&path).map(|unit| unit.0);
        let sessions = unit
            .zip(whose.as_ref())
            .map_or_else(Vec::new, |(unit, whose)| whose.of_unit(unit));
        if let Some(held) = Held::of_file(&path, sessions, unit)? {
            prompts.push((path, held));
        }
    }
    Ok(prompts)
}

fn count(state_dir: &Path) -> anyhow::Result<Vec<Held>> {
    let prompts = prompts(state_dir)?;
    Ok(prompts.into_iter().map(|(_, held)| held).collect())
}

fn remove(state_dir: &Path, goes: &Goes<'_>) -> anyhow::Result<()> {
    for (path, held) in prompts(state_dir)? {
        if goes(&held) {
            std::fs::remove_file(&path)
                .with_context(|| format!("cannot remove {}", path.display()))?;
        }
    }
    Ok(())
}
