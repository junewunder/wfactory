use jiff::Timestamp;
use serde::Serialize;
use sha2::{Digest, Sha256};
use store::Store;
use tracker::{AnsweredByEye, AskedByEye, Tracker};

use crate::attached_pictures::{AttachedPicture, TakenWhen};
use crate::check::Globs;
use crate::files_here::git_tree_of;
use crate::git::Git;
use crate::needed_checks::{ChangeHere, called_for_in_words};
use crate::owner::OwnerScope;
use crate::{DEFAULT_GIT_LIMIT, Error, Repo};

pub const SAW_COMMAND: &str = "saw";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhatToLookAt {
    pub do_this: String,
    pub should_see: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckByEye {
    name: String,
    look: WhatToLookAt,
    covers: Globs,
}

impl CheckByEye {
    pub fn new(
        name: &str,
        look: WhatToLookAt,
        paths: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<CheckByEye, Error> {
        let covers = Globs::new(paths, |pattern, why| Error::BadCoveredPattern {
            check: name.to_owned(),
            pattern,
            why,
        })?;
        let check = CheckByEye {
            name: in_one_line(name),
            look: WhatToLookAt {
                do_this: in_one_line(&look.do_this),
                should_see: in_one_line(&look.should_see),
            },
            covers,
        };
        let left_out = [
            (check.name.is_empty(), "a name"),
            (check.look.do_this.is_empty(), "what to do, in do_this"),
            (
                check.look.should_see.is_empty(),
                "what should be seen, in should_see",
            ),
            (
                check.covers.patterns().is_empty(),
                "the paths that call for it",
            ),
        ];
        match left_out.into_iter().find(|(is_left_out, _)| *is_left_out) {
            Some((_, needs)) => Err(Error::CheckByEyeLacks {
                check: check.name,
                needs,
            }),
            None => Ok(check),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn look(&self) -> &WhatToLookAt {
        &self.look
    }

    pub fn covered_patterns(&self) -> &[String] {
        self.covers.patterns()
    }

    pub(crate) fn is_called_for_by(&self, path: &str) -> bool {
        self.covers.matches(path)
    }

    fn asked_of(&self, files: &FilesListed) -> AskedByEye {
        AskedByEye {
            check: self.name.clone(),
            do_this: self.look.do_this.clone(),
            should_see: self.look.should_see.clone(),
            files_under: self.files_under(files),
        }
    }

    pub(crate) fn files_under(&self, files: &FilesListed) -> String {
        files.under(&self.covers)
    }
}

pub(crate) fn in_one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) struct FilesListed(String);

impl FilesListed {
    pub(crate) fn of(scope: &OwnerScope, files: &str) -> Result<FilesListed, Error> {
        let listed = Git::limited_to(DEFAULT_GIT_LIMIT).run(
            &scope.checkout,
            &["ls-tree", "-r", "-z", "--full-tree", git_tree_of(files)],
        )?;
        Ok(FilesListed(listed))
    }

    fn under(&self, covers: &Globs) -> String {
        let mut digest = Sha256::new();
        for entry in self.0.split_terminator('\0') {
            if entry
                .split_once('\t')
                .is_some_and(|(_, path)| covers.matches(path))
            {
                digest.update(entry.as_bytes());
                digest.update([0]);
            }
        }
        digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SaidByAPerson {
    pub said: String,
    pub at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "seen", rename_all = "snake_case")]
pub enum SeenOnTheseFiles {
    AsItShouldBe(SaidByAPerson),
    NotAsItShouldBe(SaidByAPerson),
    WaitsForAPerson,
}

impl From<Option<AnsweredByEye>> for SeenOnTheseFiles {
    fn from(answered: Option<AnsweredByEye>) -> SeenOnTheseFiles {
        let Some(AnsweredByEye {
            as_it_should_be,
            said,
            at,
        }) = answered
        else {
            return SeenOnTheseFiles::WaitsForAPerson;
        };
        let said = SaidByAPerson { said, at };
        if as_it_should_be {
            SeenOnTheseFiles::AsItShouldBe(said)
        } else {
            SeenOnTheseFiles::NotAsItShouldBe(said)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NeededByEye {
    pub check: String,
    pub do_this: String,
    pub should_see: String,
    pub covers: Vec<String>,
    pub called_for_by: Vec<String>,
    #[serde(flatten)]
    pub on_these_files: SeenOnTheseFiles,
    pub pictures: Vec<AttachedPicture>,
}

pub(crate) fn what_to_look_at(do_this: &str, should_see: &str) -> String {
    format!(
        "To do: {}. To be seen: {}.",
        do_this.trim_end_matches('.'),
        should_see.trim_end_matches('.')
    )
}

impl NeededByEye {
    pub fn in_words(&self) -> String {
        let look = what_to_look_at(&self.do_this, &self.should_see);
        let stands = match &self.on_these_files {
            SeenOnTheseFiles::AsItShouldBe(SaidByAPerson { said, at }) => {
                format!("a person saw at {at} that it is as it should be: {said:?}")
            }
            SeenOnTheseFiles::NotAsItShouldBe(SaidByAPerson { said, at }) => {
                format!(
                    "failed: a person saw at {at} that it is not as it should be: {said:?} {look}"
                )
            }
            SeenOnTheseFiles::WaitsForAPerson => format!(
                "waits for a person, since no command can judge it. {look} Only a person answers it, in a terminal of their own in this checkout, with the factory's command {SAW_COMMAND}."
            ),
        };
        let pictures: String = match &self.on_these_files {
            SeenOnTheseFiles::AsItShouldBe(_) => String::new(),
            _ => self
                .pictures
                .iter()
                .map(|picture| format!("\n  - A picture from {}", picture.in_words()))
                .collect(),
        };
        format!(
            "- {}, called for by {}: {stands}{pictures}",
            self.check,
            called_for_in_words(&self.called_for_by)
        )
    }

    pub fn pictures_from(&self, taken: TakenWhen) -> impl Iterator<Item = &AttachedPicture> {
        self.pictures
            .iter()
            .filter(move |picture| picture.taken == taken)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerByEye {
    pub check: String,
    pub as_it_should_be: bool,
    pub said: String,
}

impl OwnerScope {
    pub(crate) fn check_by_eye_named(&self, name: &str) -> Result<&CheckByEye, Error> {
        self.by_eye
            .iter()
            .find(|check| check.name == name)
            .ok_or_else(|| {
                let names: Vec<&str> = self.by_eye.iter().map(CheckByEye::name).collect();
                Error::NoSuchCheckByEye {
                    name: name.to_owned(),
                    names: names.join(", "),
                }
            })
    }

    pub(crate) fn needed_by_eye(
        &self,
        store: &mut Store,
        repo: &Repo,
        change: &ChangeHere,
    ) -> Result<Vec<NeededByEye>, Error> {
        let mut listed = None;
        let mut needed = Vec::new();
        for check in &self.by_eye {
            let called_for_by = change.calling_for(|path| check.is_called_for_by(path));
            if called_for_by.is_empty() {
                continue;
            }
            let (files, attached) = match &mut listed {
                Some(read) => read,
                unread => unread.insert((
                    FilesListed::of(self, &change.files)?,
                    self.attached_here(store, repo, change)?,
                )),
            };
            let answered = Tracker::new(store).answered_by_eye(&check.asked_of(files))?;
            needed.push(NeededByEye {
                check: check.name.clone(),
                do_this: check.look.do_this.clone(),
                should_see: check.look.should_see.clone(),
                covers: check.covered_patterns().to_vec(),
                called_for_by,
                on_these_files: answered.into(),
                pictures: attached.to(check, files),
            });
        }
        Ok(needed)
    }

    pub fn answer_by_eye(
        &self,
        store: &mut Store,
        now: Timestamp,
        repo: &Repo,
        answer: &AnswerByEye,
    ) -> Result<NeededByEye, Error> {
        let check = self.check_by_eye_named(&answer.check)?;
        let said = in_one_line(&answer.said);
        if said.is_empty() {
            return Err(Error::NothingSaidOfWhatWasSeen);
        }
        let change = self.change_here(repo)?;
        let called_for_by = change.calling_for(|path| check.is_called_for_by(path));
        if called_for_by.is_empty() {
            return Err(Error::CheckByEyeNotCalledFor {
                check: check.name.clone(),
                covers: check.covered_patterns().join(", "),
                checkout: self.checkout.clone(),
            });
        }
        let files = FilesListed::of(self, &change.files)?;
        let pictures = self.attached_here(store, repo, &change)?.to(check, &files);
        let asked = check.asked_of(&files);
        let answered = AnsweredByEye {
            as_it_should_be: answer.as_it_should_be,
            said,
            at: now,
        };
        Tracker::new(store).answer_by_eye(asked, &change.files, &answered)?;
        Ok(NeededByEye {
            check: check.name.clone(),
            do_this: check.look.do_this.clone(),
            should_see: check.look.should_see.clone(),
            covers: check.covered_patterns().to_vec(),
            called_for_by,
            on_these_files: Some(answered).into(),
            pictures,
        })
    }
}
