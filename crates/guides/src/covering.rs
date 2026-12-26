use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::Serialize;
use serde_json::json;
use wf::Hand;
use wf::first_look::{WorkTree, work_tree_holding};

use crate::checkout::{blob_text, files_in, guides_files_at, is_a_guides_file, tree_around};
use crate::cues::paths::what_it_is_about;
use crate::default_branch::{Shared, commit_shared_with};
use crate::document::Named;
use crate::guide::Guide;
use crate::tried::SOMETHING_IS_WRONG;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    Added,
    Edited,
    Removed,
}

impl Change {
    pub fn in_words(self) -> &'static str {
        match self {
            Change::Added => "added",
            Change::Edited => "edited",
            Change::Removed => "removed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Covering {
    pub file: String,
    pub cue: String,
    pub covers: BTreeSet<String>,
    pub own_text_changed: BTreeMap<String, Change>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ForFiles {
    pub since: Option<String>,
    pub files: BTreeSet<String>,
    pub guides: Vec<Covering>,
    pub faults: Vec<String>,
}

type Changes = BTreeMap<PathBuf, Change>;

#[derive(Default)]
struct Texts {
    of: BTreeMap<PathBuf, String>,
    faults: Vec<String>,
}

pub fn for_files(root: &Path, files: &[PathBuf]) -> anyhow::Result<ForFiles> {
    let tree = tree_around(root)?;
    let here = files_in(&tree)?;
    let mut named = BTreeSet::new();
    for file in files {
        named.extend(files_named(file, &tree, &here)?);
    }
    let now = Texts::in_the_work_tree(&tree, &here);
    Ok(covering(
        None,
        now,
        Texts::default(),
        &named,
        &Changes::new(),
    ))
}

pub fn for_changed(root: &Path, repo: &lane::Repo) -> anyhow::Result<ForFiles> {
    let tree = tree_around(root)?;
    let since = match commit_shared_with(&tree, repo) {
        Shared::At(since) => since,
        Shared::CannotTell(why) => bail!("what changed cannot be told, since {why}"),
        Shared::NothingIsCommitted => {
            bail!("nothing is committed here to compare with: name the files instead")
        }
    };
    let mut changes = changes_between(&tree, &since, None)?;
    let untracked = ["ls-files", "-z", "--others", "--exclude-standard"];
    for file in split(&tree.git(&untracked, None, None)?) {
        changes
            .entry(file)
            .and_modify(|change| *change = Change::Edited)
            .or_insert(Change::Added);
    }
    let now = Texts::in_the_work_tree(&tree, &files_in(&tree)?);
    for_changes(&tree, since, now, &changes)
}

pub fn for_commit(root: &Path, since: &str, commit: &str) -> anyhow::Result<ForFiles> {
    let tree = tree_around(root)?;
    let changes = changes_between(&tree, since, Some(commit))?;
    let now = Texts::at(&tree, commit, |_| true)?;
    for_changes(&tree, since.to_owned(), now, &changes)
}

fn for_changes(
    tree: &WorkTree,
    since: String,
    now: Texts,
    changes: &Changes,
) -> anyhow::Result<ForFiles> {
    let before = Texts::at(tree, &since, |file| changes.contains_key(file))?;
    let files = changes.keys().cloned().collect();
    Ok(covering(Some(since), now, before, &files, changes))
}

impl Texts {
    fn in_the_work_tree(tree: &WorkTree, files: &[PathBuf]) -> Texts {
        let mut texts = Texts::default();
        for file in files.iter().filter(|file| is_a_guides_file(file)) {
            match std::fs::read_to_string(tree.folder().join(file)) {
                Ok(text) => {
                    texts.of.insert(file.clone(), text);
                }
                Err(error) => texts
                    .faults
                    .push(format!("{}: it cannot be read: {error}", file.display())),
            }
        }
        texts
    }

    fn at(tree: &WorkTree, commit: &str, wanted: impl Fn(&Path) -> bool) -> anyhow::Result<Texts> {
        let mut texts = Texts::default();
        for (file, blob) in guides_files_at(tree, commit)? {
            if wanted(&file) {
                let text = blob_text(tree, &blob)?;
                texts.of.insert(file, text);
            }
        }
        Ok(texts)
    }
}

fn covering(
    since: Option<String>,
    now: Texts,
    before: Texts,
    files: &BTreeSet<PathBuf>,
    changes: &Changes,
) -> ForFiles {
    let mut found: BTreeMap<PathBuf, Covering> = BTreeMap::new();
    let mut add = |file: &Path, text: &str| -> Result<(), Vec<String>> {
        for guide in Guide::every_area_in(file, text)? {
            let is_about = what_it_is_about(&guide);
            let covers: BTreeSet<String> = files
                .iter()
                .filter(|file| is_about(file))
                .map(|file| shown(file))
                .collect();
            if covers.is_empty() {
                continue;
            }
            let entry = found.entry(file.to_path_buf()).or_insert_with(|| Covering {
                file: shown(file),
                cue: String::new(),
                covers: BTreeSet::new(),
                own_text_changed: BTreeMap::new(),
            });
            entry.cue.clone_from(&guide.cue);
            entry.covers.extend(covers);
            let own = std::iter::once(file.to_path_buf()).chain(document_of(&guide));
            entry
                .own_text_changed
                .extend(own.filter_map(|text| Some((shown(&text), *changes.get(&text)?))));
        }
        Ok(())
    };
    for (file, text) in &before.of {
        let _was_no_whole_guide_then = add(file, text);
    }
    let mut faults = now.faults;
    for (file, text) in &now.of {
        if let Err(wrong) = add(file, text) {
            faults.extend(wrong.iter().map(|it| format!("{}: {it}", file.display())));
        }
    }
    ForFiles {
        since,
        files: files.iter().map(|file| shown(file)).collect(),
        guides: found.into_values().collect(),
        faults,
    }
}

fn document_of(guide: &Guide) -> Option<PathBuf> {
    let named = Named::read(guide.from.as_deref()?, guide.folder()).ok()?;
    Some(named.path().to_path_buf())
}

fn files_named(file: &Path, tree: &WorkTree, here: &[PathBuf]) -> anyhow::Result<Vec<PathBuf>> {
    let named = std::path::absolute(file)?;
    let real = named.canonicalize().unwrap_or(named);
    if real.is_dir()
        && let Ok(folder) = real.strip_prefix(tree.folder())
    {
        let below = here.iter().filter(|file| file.starts_with(folder));
        return Ok(below.cloned().collect());
    }
    work_tree_holding(&real)
        .filter(|(around, _)| around.folder() == tree.folder())
        .map(|(_, place)| vec![place])
        .with_context(|| format!("{} is not in the checkout {}", file.display(), tree.top))
}

fn changes_between(tree: &WorkTree, since: &str, until: Option<&str>) -> anyhow::Result<Changes> {
    let mut asked = vec![
        "diff",
        "--name-status",
        "--no-renames",
        "--no-relative",
        "-z",
    ];
    asked.push(since);
    asked.extend(until);
    asked.push("--");
    let answer = tree.git(&asked, None, None)?;
    let parts: Vec<&[u8]> = answer.split(|byte| *byte == 0).collect();
    let (pairs, _) = parts.as_chunks::<2>();
    Ok(pairs
        .iter()
        .map(|[status, file]| {
            let change = match *status {
                b"A" => Change::Added,
                b"D" => Change::Removed,
                _ => Change::Edited,
            };
            (PathBuf::from(OsStr::from_bytes(file)), change)
        })
        .collect())
}

fn split(listed: &[u8]) -> impl Iterator<Item = PathBuf> + '_ {
    listed
        .split(|byte| *byte == 0)
        .filter(|file| !file.is_empty())
        .map(|file| PathBuf::from(OsStr::from_bytes(file)))
}

fn shown(file: &Path) -> String {
    file.display().to_string()
}

pub fn show(files: &[PathBuf], hand: &Hand<'_>) -> anyhow::Result<()> {
    let root = hand.root()?;
    let found = if files.is_empty() {
        for_changed(root, &hand.default_branch()?)?
    } else {
        for_files(root, files)?
    };
    let mut human: Vec<String> = found.guides.iter().map(in_words).collect();
    if found.files.is_empty() {
        human.push(String::from(
            "No file to look for: nothing differs, or the folders named hold none git sees.",
        ));
    } else if found.guides.is_empty() {
        human.push(String::from(
            "No guide here has paths that cover these files.",
        ));
    }
    if !found.faults.is_empty() {
        human.push(String::from(SOMETHING_IS_WRONG));
    }
    hand.show(&human.join("\n"), &json!(found))
}

fn in_words(guide: &Covering) -> String {
    let covers: Vec<&str> = guide.covers.iter().map(String::as_str).collect();
    let mut lines = vec![
        guide.file.clone(),
        format!("  {}", guide.cue),
        format!("  covers: {}", covers.join(", ")),
    ];
    lines.extend(
        guide
            .own_text_changed
            .iter()
            .map(|(text, change)| format!("  itself changed: {text} was {}", change.in_words())),
    );
    lines.join("\n")
}
