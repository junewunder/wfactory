use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::branch::commit_here;
use crate::host::plain_git::{Branches, PlainGit, holds, needs_a_host, short};
use crate::opened::{
    BaseTip, Draft, ONLY_CHECKS_RENEWED, form, left_as_they_were, refuse_what_may_not_be_sent,
    verified_on, with_its_checks_renewed,
};
use crate::rules::files::{Files, escaped};

const FOLDER: &str = "branches-described";
const TEXT: &str = "description.md";
const ABOUT: &str = "about.json";
const SIGNED: &str = "signed";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    pub title: String,
    pub base: String,
    pub commit: String,
}

pub struct Description {
    pub folder: PathBuf,
}

impl Description {
    pub fn of(state_dir: &Path, branch: &str) -> Description {
        Description {
            folder: state_dir
                .join(FOLDER)
                .join(escaped(branch).replace('/', "%2F")),
        }
    }

    pub fn file(&self) -> PathBuf {
        self.folder.join(TEXT)
    }

    fn read_file(&self, name: &str) -> anyhow::Result<Option<String>> {
        let file = self.folder.join(name);
        match std::fs::read_to_string(&file) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error).with_context(|| format!("cannot read {}", file.display())),
        }
    }

    pub fn read(&self) -> anyhow::Result<Option<About>> {
        self.read_file(ABOUT)?
            .map(|about| {
                serde_json::from_str(&about).with_context(|| {
                    format!(
                        "{} is not as open wrote it: remove it and call open again",
                        self.folder.join(ABOUT).display()
                    )
                })
            })
            .transpose()
    }

    pub fn text(&self) -> anyhow::Result<String> {
        Ok(self.read_file(TEXT)?.unwrap_or_default())
    }

    pub fn signing_matches(&self, commit: &str, settings: Option<&str>) -> anyhow::Result<bool> {
        match settings {
            Some(settings) => Ok(self.read_file(SIGNED)? == Some(format!("{commit} {settings}"))),
            None => Ok(true),
        }
    }

    pub fn keep_signed(&self, commit: &str, settings: &str) -> anyhow::Result<()> {
        self.writes(SIGNED, &format!("{commit} {settings}"))
    }

    fn writes(&self, name: &str, text: &str) -> anyhow::Result<()> {
        let file = self.folder.join(name);
        let cannot = || format!("cannot write {}", file.display());
        std::fs::create_dir_all(&self.folder).with_context(cannot)?;
        let mut partial = tempfile::NamedTempFile::new_in(&self.folder).with_context(cannot)?;
        partial.write_all(text.as_bytes()).with_context(cannot)?;
        partial.persist(&file).with_context(cannot)?;
        Ok(())
    }

    fn keeps(&self, about: &About, text: &str) -> anyhow::Result<()> {
        self.writes(TEXT, text)?;
        self.writes(ABOUT, &serde_json::to_string_pretty(about)?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Described {
    pub branch: String,
    pub base: String,
    pub title: String,
    pub commit: String,
    pub description: PathBuf,
    pub created: bool,
    pub only_checks_renewed: bool,
    pub verified: String,
    pub notes: Vec<String>,
}

impl Described {
    pub fn human(&self) -> String {
        let done = if self.created { "Wrote" } else { "Updated" };
        let mut said = vec![
            format!(
                "{done} the description of {}, to merge into {}, at commit {}: {}",
                self.branch,
                self.base,
                short(&self.commit),
                self.description.display()
            ),
            String::from(
                "This repository has no remote, so nothing was pushed, and only who reads that file sees it.",
            ),
            format!("wf's part of the description says: {}", self.verified),
        ];
        if self.only_checks_renewed {
            said.push(String::from(ONLY_CHECKS_RENEWED));
        }
        said.extend(self.notes.iter().map(|note| format!("Note: {note}.")));
        said.join("\n")
    }
}

impl PlainGit<'_> {
    pub fn describes(&self, draft: &Draft) -> anyhow::Result<Described> {
        refuse_what_may_not_be_sent(self.checkout, draft)?;
        if draft.closes.is_some() {
            return needs_a_host(
                "closes names an issue of a host",
                "leave it out, and say in a section what the change settles",
            );
        }
        let Branches {
            branch,
            head,
            base,
            base_tip,
        } = self.branches(draft.base.as_deref())?;
        ensure!(
            !holds(self.root(), &base_tip, &head)?,
            "{branch} has no commit that {base} lacks: commit the change first"
        );
        let description = self.description_of(&branch);
        let before = match description.read()? {
            Some(about) if !holds(self.root(), &base_tip, &about.commit)? => Some(about),
            _ => None,
        };
        let title = match (&draft.title, &before) {
            (Some(title), _) => title.trim().to_owned(),
            (None, Some(before)) => before.title.clone(),
            (None, None) => bail!(
                "{branch} has no description to renew yet: to write one, give a title and sections"
            ),
        };
        let form = match &draft.title {
            Some(_) => {
                let files = Files::of_this_clone(self.root(), &base_tip);
                let templates = self.asks_at(&base_tip).templates;
                Some(form(&templates, |template| files.text_of(template), draft)?)
            }
            None => None,
        };
        let here = commit_here(self.root())?;
        let verified = verified_on(self.checkout, &here)?;
        let existing = match before {
            Some(_) => description.text()?,
            None => String::new(),
        };
        let mut notes = Vec::new();
        let body = match form {
            Some(mut form) => {
                let base = BaseTip {
                    root: self.root(),
                    branch: &base,
                    commit: &base_tip,
                };
                let merged = form.described(&existing, &verified, &here, &base)?;
                notes.append(&mut form.notes);
                notes.extend(left_as_they_were(&merged));
                merged.body
            }
            None => with_its_checks_renewed(&existing, &verified, &here, &branch)?,
        };
        if before.as_ref().is_some_and(|before| before.title != title) {
            notes.push(String::from("it had another title before"));
        }
        if draft.ready {
            notes.push(String::from(
                "ready changes nothing here, since without a host there are no drafts",
            ));
        }
        let about = About {
            title,
            base,
            commit: here.commit,
        };
        description.keeps(&about, &body)?;
        Ok(Described {
            branch,
            base: about.base,
            title: about.title,
            commit: about.commit,
            description: description.file(),
            created: before.is_none(),
            only_checks_renewed: draft.title.is_none(),
            verified: verified.headline,
            notes,
        })
    }
}
