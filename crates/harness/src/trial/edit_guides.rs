use std::path::Path;

use guides::Guide;
use wf::Value;

use super::older_base::file_at;
use crate::arm::Arm;
use crate::guide::Moment;

pub const OBSERVED: &str = "base_gives_no_guide_on_edit";
const SETTINGS: &str = ".claude/settings.json";
const LAUNCHER: &str = "crates/harness/hook.sh";
const AFTER_A_TOOL: &str = "PostToolUse";
const PATHS: &str = "paths";

pub fn are_placed_by(arm: &Arm) -> bool {
    arm.guides.at(Moment::Edit).next().is_some()
}

pub fn why_not_given(arm: &Arm, repo: &Path, base: &str) -> Result<Option<String>, String> {
    for guide in arm.guides.at(Moment::Edit) {
        if let Some(lacks) = what_the_base_lacks(guide, repo, base)? {
            return Ok(Some(format!(
                "the arm {} gives the guide {name} at the first edit under its paths, and {lacks}, so its sessions would work without this build's guide and nothing would say so: choose a case whose base has both, or place the guide with up-front-{name} or cue-{name}, which need neither",
                arm.name,
                name = guide.name
            )));
        }
    }
    Ok(None)
}

fn what_the_base_lacks(guide: &Guide, repo: &Path, base: &str) -> Result<Option<String>, String> {
    let file = guide.file();
    let Some(text) = file_at(repo, base, file)? else {
        return Ok(Some(format!("the case's base has no {}", file.display())));
    };
    if !Guide::read(file, &text).is_ok_and(|its| is_given_alike(&its, guide)) {
        return Ok(Some(format!(
            "{} at the case's base has another body or other paths",
            file.display()
        )));
    }
    let has_the_hook = file_at(repo, base, Path::new(LAUNCHER))?.is_some()
        && file_at(repo, base, Path::new(SETTINGS))?.is_some_and(|text| starts_the_launcher(&text));
    Ok((!has_the_hook).then(|| {
        format!("no {AFTER_A_TOOL} hook in {SETTINGS} at the case's base starts {LAUNCHER}")
    }))
}

fn is_given_alike(one: &Guide, other: &Guide) -> bool {
    one.body == other.body && one.called_for_by(PATHS) == other.called_for_by(PATHS)
}

fn starts_the_launcher(settings: &str) -> bool {
    let settings: Value = serde_json::from_str(settings).unwrap_or_default();
    let groups = settings["hooks"][AFTER_A_TOOL].as_array();
    groups
        .into_iter()
        .flatten()
        .filter_map(|group| group["hooks"].as_array())
        .flatten()
        .filter_map(|hook| hook["command"].as_str())
        .any(|command| command.contains(LAUNCHER))
}

#[cfg(test)]
mod tests;
