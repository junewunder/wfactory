use std::collections::BTreeMap;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wf::{SessionTool, ToolFn};

use crate::checkout::{self, InCheckout, in_checkout};
use crate::cues::{commands, paths, words};
use crate::guide::{BODY_MAX_WORDS, FENCE, Guide, is_name};
use crate::quotes::on_one_line;

const TOOL: &str = "keep_correction";
const WORDS_IN_A_NAME: usize = 6;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Correction {
    correction: String,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    commands: Vec<String>,
    #[serde(default)]
    words: Vec<String>,
    check: Option<String>,
    why_no_check: Option<String>,
    name: Option<String>,
    #[serde(default)]
    beside: Vec<String>,
}

#[derive(Serialize)]
struct Front<'a> {
    cue: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(flatten)]
    called_for_by: BTreeMap<&'static str, &'a [String]>,
}

pub fn tool() -> SessionTool {
    let text = |says: &str| json!({ "type": "string", "description": says });
    let texts =
        |says: &str| json!({ "type": "array", "items": { "type": "string" }, "description": says });
    SessionTool {
        name: TOOL.to_owned(),
        description: String::from(
            "Call this when the person corrects how you work in this repository, such as \"never do that here\", instead of saving a note only this machine has. Say which check, lint, type, test or guard will refuse the mistake, and add it in this change. Only when none can, say why, and a guide is written into the checkout, uncommitted, for later sessions that do such work. Give check or why_no_check, and at least one of paths, commands and words. The repository keeps the guide, so leave out names, hostnames and secrets.",
        ),
        input_schema: json!({
            "type": "object",
            "properties": {
                "correction": text(&format!("What to do or not to do, in your own words, for a session that knows nothing of this one. A guide's text is this, so at most {BODY_MAX_WORDS} words")),
                "paths": texts("The files it applies to, as globs from the top of the checkout, such as src/parser/** or Cargo.toml. A guide is given when one of them is changed"),
                "commands": texts("The commands it applies to, each a program with its first arguments, such as git worktree add. A guide is given after one of them ran. A guard can refuse one before it runs, which counts as a check"),
                "words": texts("Words a request says when it applies. A session someone opened gets a guide beside the first message the person types that says one of them, and a lane only when its factory looks for them, so give paths too where there are any"),
                "check": text("Which check, lint, type, test or guard will refuse the mistake"),
                "why_no_check": text("Why no check, lint, type, test or guard can refuse the mistake"),
                "name": text("A name for the guide, in lowercase letters, digits and dashes. Left out, it is made of the correction's first words"),
                "beside": texts("Names of guides an earlier answer said apply in the same place, once you read them and they are about something else"),
            },
            "required": ["correction"],
            "additionalProperties": false,
        }),
        call: ToolFn::InOpenedSessions(|checkout, arguments| keep(checkout.root, arguments)),
    }
}

fn keep(root: &Path, arguments: &Value) -> Result<String, String> {
    let mut given = Correction::deserialize(arguments).map_err(|error| error.to_string())?;
    for list in [&mut given.paths, &mut given.commands, &mut given.words] {
        list.retain(|one| !one.trim().is_empty());
    }
    if given.correction.trim().is_empty() {
        return Err(String::from(
            "correction is empty: say what to do or not to do",
        ));
    }
    if given.paths.is_empty() && given.commands.is_empty() && given.words.is_empty() {
        return Err(String::from(
            "nothing says when the correction applies, so no session would hear of it: give paths, commands or words",
        ));
    }
    match (said(&given.check), said(&given.why_no_check)) {
        (None, None) => Err(String::from(
            "give check, the check, lint, type, test or guard that will refuse the mistake, or, when none can, why_no_check, the reason",
        )),
        (Some(_), Some(_)) => Err(String::from(
            "check says something can refuse the mistake and why_no_check says nothing can: give the one that is true",
        )),
        (Some(check), None) => Ok(format!(
            "No guide is written. Add this check in this change: {check}\nSee it refuse the mistake once, and let its message name what to do instead."
        )),
        (None, Some(reason)) => write_guide(root, &given, reason),
    }
}

fn said(answer: &Option<String>) -> Option<String> {
    answer
        .as_deref()
        .map(on_one_line)
        .filter(|answer| !answer.is_empty())
}

fn write_guide(root: &Path, given: &Correction, reason: String) -> Result<String, String> {
    let name = given
        .name
        .clone()
        .unwrap_or_else(|| made_of(&given.correction));
    if !is_name(&name) {
        return Err(format!(
            "{name:?} is no name for a guide: give name, in lowercase letters, digits and dashes, a letter first"
        ));
    }
    let file = checkout::file_of(&name);
    let text = text_of(given, reason)?;
    let guide = Guide::read(&file, &text).map_err(|faults| faults.join("\n"))?;
    let cannot = |error: anyhow::Error| format!("no guide is written: {error:#}");
    let tree = checkout::tree_around(root).map_err(cannot)?;
    let files = checkout::files_in(&tree).map_err(cannot)?;
    let unmatched = paths::that_match_none_of(&given.paths, &files);
    if !unmatched.is_empty() {
        return Err(format!(
            "no file git sees here matches {}: correct it, and for a folder write FOLDER/**",
            unmatched.join(", ")
        ));
    }
    let here = in_checkout(tree.folder()).map_err(cannot)?;
    if let Some(same) = here.guides.iter().find(|other| other.name == name) {
        return Err(format!(
            "{} has that name: change it if it is about this, or give another name",
            same.file().display()
        ));
    }
    let doubled: Vec<&Guide> = here
        .guides
        .iter()
        .filter(|other| !given.beside.contains(&other.name))
        .filter(|other| apply_together(&guide, other, &files))
        .collect();
    if !doubled.is_empty() {
        return Err(change_one_of(&doubled));
    }
    write_new(tree.folder(), &file, &text).map_err(cannot)?;
    Ok(written(&tree.folder().join(&file), given, &here))
}

fn made_of(correction: &str) -> String {
    correction
        .replace(['\'', '\u{2019}'], "")
        .to_lowercase()
        .split(|letter: char| !letter.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .skip_while(|word| word.starts_with(|first: char| first.is_ascii_digit()))
        .take(WORDS_IN_A_NAME)
        .collect::<Vec<_>>()
        .join("-")
}

fn text_of(given: &Correction, reason: String) -> Result<String, String> {
    let to = AppliesTo {
        paths: &given.paths,
        commands: &given.commands,
        words: &given.words,
    };
    let front = front_matter(&to, Some(reason))?;
    Ok(format!(
        "{FENCE}\n{front}{FENCE}\n\n{}\n",
        given.correction.trim()
    ))
}

pub struct AppliesTo<'a> {
    pub paths: &'a [String],
    pub commands: &'a [String],
    pub words: &'a [String],
}

pub fn front_matter(to: &AppliesTo<'_>, reason: Option<String>) -> Result<String, String> {
    let called_for_by = [
        (paths::KIND.key, to.paths),
        (words::KIND.key, to.words),
        (commands::KIND.key, to.commands),
    ];
    let front = Front {
        cue: cue(to),
        reason,
        called_for_by: called_for_by
            .into_iter()
            .filter(|(_, written)| !written.is_empty())
            .collect(),
    };
    toml::to_string(&front).map_err(|error| error.to_string())
}

fn cue(to: &AppliesTo<'_>) -> String {
    let applies: Vec<String> = [
        ("change", to.paths),
        ("run", to.commands),
        ("be about", to.words),
    ]
    .into_iter()
    .filter(|(_, written)| !written.is_empty())
    .map(|(may, written)| format!("{may} {}", written.join(", ")))
    .collect();
    if applies.is_empty() {
        return String::new();
    }
    on_one_line(&format!("This work may {}.", applies.join(" or ")))
}

fn apply_together(new: &Guide, other: &Guide, files: &[PathBuf]) -> bool {
    let new_is_about = paths::what_it_is_about(new);
    let other_is_about = paths::what_it_is_about(other);
    let says_words_of = |guide: &Guide, words_of: &Guide| {
        let texts = guide.called_for_by(words::KIND.key);
        words_of.has_its_words_in(texts.iter().map(String::as_str))
    };
    files
        .iter()
        .any(|file| new_is_about(file) && other_is_about(file))
        || commands::share_a_command(new, other)
        || says_words_of(new, other)
        || says_words_of(other, new)
}

fn change_one_of(doubled: &[&Guide]) -> String {
    let mut named: Vec<String> = doubled
        .iter()
        .map(|guide| format!("{}: {}", guide.file().display(), guide.cue))
        .collect();
    let mut names: Vec<&str> = doubled.iter().map(|guide| guide.name.as_str()).collect();
    named.dedup();
    names.dedup();
    format!(
        "No guide is written, since these already apply in the same place:\n{}\nRead them, and change the one this correction belongs in. If they are all about something else, call again with beside {}.",
        named.join("\n"),
        json!(names)
    )
}

pub fn make_the_folder(top: &Path) -> anyhow::Result<()> {
    let folder = top.join(checkout::FOLDER);
    anyhow::ensure!(
        !folder.is_symlink(),
        "{} is a link, and git sees no file behind it: make it a folder",
        folder.display()
    );
    std::fs::create_dir_all(&folder).with_context(|| format!("cannot make {}", folder.display()))
}

pub fn write_new(top: &Path, file: &Path, text: &str) -> anyhow::Result<()> {
    make_the_folder(top)?;
    let path = top.join(file);
    let mut made = File::create_new(&path).map_err(|error| match error.kind() {
        ErrorKind::AlreadyExists => anyhow::anyhow!(
            "{} is already there: change it, or give another name",
            path.display()
        ),
        _ => anyhow::anyhow!("cannot make {}: {error}", path.display()),
    })?;
    let kept = made
        .write_all(text.as_bytes())
        .with_context(|| format!("cannot write {}", path.display()))
        .and_then(|()| is_seen_by_git(top, file));
    if kept.is_err() {
        std::fs::remove_file(&path)
            .with_context(|| format!("cannot take {} away again", path.display()))?;
    }
    kept
}

pub fn is_seen_by_git(top: &Path, file: &Path) -> anyhow::Result<()> {
    let tree = checkout::tree_around(top)?;
    anyhow::ensure!(
        checkout::files_in(&tree)?.iter().any(|seen| seen == file),
        "git ignores {}, so no other checkout would have it: take it out of .gitignore",
        file.display()
    );
    Ok(())
}

fn written(path: &Path, given: &Correction, before: &InCheckout) -> String {
    let mut lines = vec![format!(
        "Wrote {}, uncommitted. Show the person that path, and let the guide go in with this change.",
        path.display()
    )];
    let first: Vec<String> = [
        ("changes a file under", &given.paths),
        ("runs", &given.commands),
    ]
    .into_iter()
    .filter(|(_, written)| !written.is_empty())
    .map(|(does, written)| format!("{does} {}", written.join(", ")))
    .collect();
    lines.push(if first.is_empty() {
        String::from(
            "Only its words call for it: a session someone opened gets it beside the first message the person types that says one of them, and a lane only when its factory looks for them. If it is about certain files or commands, add paths or commands to it.",
        )
    } else {
        format!(
            "A session gets it after it first {}.",
            first.join(" or ")
        )
    });
    if !before.faults.is_empty() {
        lines.push(format!(
            "guides check fails on what was here before:\n{}",
            before.faults.join("\n")
        ));
    }
    lines.join("\n")
}
