use std::collections::BTreeMap;
use std::fs::Permissions;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, ensure};
use jiff::SignedDuration;
use serde::{Deserialize, Serialize};

use crate::also_told::AlsoTold;
use crate::asked::RecordedAnswer;
use crate::fingerprint::{Fingerprint, Places};
use crate::materialize::CASES_DIR;
use crate::named_results::NamedResults;
use crate::owner_choice::OwnerChoice;
use crate::referred::Referred;
use crate::split::{Split, Use};
use crate::synthetic::Synthetic;
use crate::test_paths::TestPaths;

const READ_AND_WRITTEN_AS_THE_UMASK_ALLOWS: u32 = 0o666;

#[derive(Debug)]
pub(crate) struct Manifest {
    pub(crate) title: String,
    pub(crate) origin: Origin,
    pub(crate) goal: String,
    pub(crate) split: Split,
    pub(crate) fingerprint: Option<Fingerprint>,
    pub(crate) sealed_check: Option<SealedCheck>,
    pub(crate) recorded_answer: Option<RecordedAnswer>,
}

#[derive(Debug)]
pub(crate) enum Origin {
    Past(Past),
    Synthetic(Synthetic),
}

#[derive(Debug)]
pub(crate) struct Past {
    pub(crate) unit: String,
    pub(crate) attempt: u32,
    pub(crate) base: String,
    pub(crate) landed: Option<String>,
    pub(crate) test_paths: Option<TestPaths>,
    pub(crate) also_told: Option<AlsoTold>,
    pub(crate) referred: Option<Referred>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AsWritten {
    pub(crate) title: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) synthetic: bool,
    pub(crate) unit: Option<String>,
    pub(crate) goal: String,
    pub(crate) attempt: Option<u32>,
    pub(crate) base: Option<String>,
    pub(crate) landed: Option<String>,
    pub(crate) split: Split,
    pub(crate) gate: Option<Vec<String>>,
    pub(crate) owner_choice: Option<OwnerChoice>,
    pub(crate) test_paths: Option<TestPaths>,
    pub(crate) also_told: Option<AlsoTold>,
    pub(crate) referred: Option<Referred>,
    pub(crate) fingerprint: Option<Fingerprint>,
    pub(crate) sealed_check: Option<SealedCheck>,
    pub(crate) recorded_answer: Option<RecordedAnswer>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SealedCheck {
    pub(crate) command: Vec<String>,
    #[serde(serialize_with = "jiff::fmt::serde::duration::friendly::compact::required")]
    pub(crate) time_limit: SignedDuration,
    pub(crate) files: Vec<String>,
    pub(crate) revision: Option<String>,
    pub(crate) results: Option<NamedResults>,
}

#[derive(Serialize)]
struct Sealing<'a> {
    sealed_check: &'a SealedCheck,
}

#[derive(Serialize)]
struct Recording<'a> {
    fingerprint: &'a Fingerprint,
}

#[derive(Deserialize)]
struct Recorded {
    fingerprint: Option<Places>,
}

pub(crate) struct Written {
    id: String,
    path: PathBuf,
    text: String,
}

impl Written {
    pub(crate) fn add_sealed_check(&self, check: &SealedCheck) -> anyhow::Result<()> {
        let table = toml::to_string_pretty(&Sealing {
            sealed_check: check,
        })
        .context("cannot write the sealed check as TOML")?;
        let sealed = self.with_table_at_its_end(&table);
        Manifest::described_by(&self.id, &sealed).with_context(|| {
            format!(
                "{} would not describe a case with the sealed check at its end",
                self.path.display()
            )
        })?;
        self.replace_with(
            &sealed,
            "changed while the check ran, so it is left as it is: seal the case again",
        )
    }

    pub(crate) fn record(&self, fingerprint: &Fingerprint) -> anyhow::Result<()> {
        let path = self.path.display();
        let Recorded {
            fingerprint: places,
        } = toml::from_str(&self.text)
            .with_context(|| format!("cannot find the fingerprint in {path}"))?;
        let recorded = match places {
            Some(places) => places.filled(&self.text, fingerprint),
            None => {
                let table = toml::to_string(&Recording { fingerprint })
                    .context("cannot write the fingerprint as TOML")?;
                self.with_table_at_its_end(&table)
            }
        };
        Manifest::described_by(&self.id, &recorded).with_context(|| {
            format!("{path} would not describe a case with the fingerprint in it")
        })?;
        self.replace_with(
            &recorded,
            "changed while the case was written, so its fingerprint is not recorded: run case materialize --record again",
        )
    }

    fn with_table_at_its_end(&self, table: &str) -> String {
        let gap = match self.text.ends_with('\n') {
            true => "\n",
            false => "\n\n",
        };
        format!("{}{gap}{table}", self.text)
    }

    fn replace_with(&self, text: &str, if_changed: &str) -> anyhow::Result<()> {
        let path = self.path.display();
        let now = std::fs::read_to_string(&self.path)
            .with_context(|| format!("cannot read {path} again"))?;
        ensure!(now == self.text, "{path} {if_changed}");
        let directory = self
            .path
            .parent()
            .with_context(|| format!("{path} is in no directory"))?;
        let cannot = || format!("cannot write {path}");
        let permissions = std::fs::metadata(&self.path)
            .with_context(cannot)?
            .permissions();
        let partial = tempfile::NamedTempFile::new_in(directory).with_context(cannot)?;
        std::fs::write(partial.path(), text).with_context(cannot)?;
        partial
            .as_file()
            .set_permissions(permissions)
            .with_context(cannot)?;
        partial.persist(&self.path).with_context(cannot)?;
        Ok(())
    }
}

impl AsWritten {
    fn origin(&mut self, id: &str) -> anyhow::Result<Origin> {
        let revision = self
            .sealed_check
            .as_ref()
            .is_some_and(|check| check.revision.is_some());
        if self.synthetic {
            let of_past_work: Vec<&str> = [
                ("unit", self.unit.is_some()),
                ("attempt", self.attempt.is_some()),
                ("base", self.base.is_some()),
                ("landed", self.landed.is_some()),
                ("test_paths", self.test_paths.is_some()),
                ("also_told", self.also_told.is_some()),
                ("referred", self.referred.is_some()),
                ("sealed_check.revision", revision),
            ]
            .into_iter()
            .filter_map(|(name, given)| given.then_some(name))
            .collect();
            ensure!(
                of_past_work.is_empty(),
                "it is synthetic, so no past work can be named in it, and it has {}: remove that, or remove synthetic if it freezes a past assignment",
                of_past_work.join(", ")
            );
            let owner_choice = self.owner_choice.take();
            if let Some(choice) = &owner_choice {
                choice.refuse_without_two_options()?;
            }
            return Ok(Origin::Synthetic(Synthetic::called(
                id,
                self.gate.take(),
                owner_choice,
            )));
        }
        let missing = |name| {
            format!(
                "it has no {name}: give the one of the past assignment, or write synthetic = true for a case written by hand"
            )
        };
        let past = Past {
            unit: self.unit.take().with_context(|| missing("unit"))?,
            attempt: self.attempt.with_context(|| missing("attempt"))?,
            base: self.base.take().with_context(|| missing("base"))?,
            landed: self.landed.take(),
            test_paths: self.test_paths.take(),
            also_told: self.also_told.take(),
            referred: self.referred.take(),
        };
        ensure!(
            self.gate.is_none(),
            "it freezes a past assignment, whose trials use the factory's own gate, and it has gate: remove that"
        );
        ensure!(
            self.owner_choice.is_none(),
            "it freezes a past assignment, whose journal says whether its session needed the operator, and it has owner_choice: remove that"
        );
        Ok(Origin::Past(past))
    }

    pub(crate) fn to_toml(&self) -> anyhow::Result<String> {
        toml::to_string(self).context("cannot write the case as TOML")
    }
}

impl Past {
    pub(crate) fn landed(&self) -> anyhow::Result<&str> {
        self.landed.as_deref().context(
            "its file names no landed revision, so its unit had not landed when the case was made: once it has, remove the file and run case cut again",
        )
    }
}

impl Manifest {
    pub(crate) fn described_by(id: &str, text: &str) -> anyhow::Result<Manifest> {
        let mut written: AsWritten = toml::from_str(text)?;
        let origin = written.origin(id)?;
        let AsWritten {
            title,
            goal,
            split,
            fingerprint,
            sealed_check,
            recorded_answer,
            ..
        } = written;
        Ok(Manifest {
            title,
            origin,
            goal,
            split,
            fingerprint,
            sealed_check,
            recorded_answer,
        })
    }

    pub(crate) fn title_on_one_line(&self) -> String {
        self.title.replace(['\r', '\n'], " ")
    }

    pub(crate) fn past(&self) -> Option<&Past> {
        match &self.origin {
            Origin::Past(past) => Some(past),
            Origin::Synthetic(_) => None,
        }
    }

    pub(crate) fn synthetic(&self) -> Option<&Synthetic> {
        match &self.origin {
            Origin::Past(_) => None,
            Origin::Synthetic(synthetic) => Some(synthetic),
        }
    }

    pub(crate) fn referred(&self) -> Option<&Referred> {
        self.past()?
            .referred
            .as_ref()
            .filter(|referred| referred.keeps_any())
    }

    pub(crate) fn unit(&self) -> Option<&str> {
        self.past().map(|past| past.unit.as_str())
    }

    pub(crate) fn open(root: &Path, id: &str, purpose: Use) -> anyhow::Result<Manifest> {
        Manifest::open_as_written(root, id, purpose).map(|(manifest, _)| manifest)
    }

    pub(crate) fn open_as_written(
        root: &Path,
        id: &str,
        purpose: Use,
    ) -> anyhow::Result<(Manifest, Written)> {
        let (manifest, written) = Manifest::as_written(root, id)?;
        ensure!(
            purpose.may_open(manifest.split),
            "{} ({id}) is held out, so development use may not open it: choose a development case, or pass --use evaluation if this run judges finished work",
            manifest.title
        );
        tracing::info!(
            name: "case.opened",
            case = id,
            title = manifest.title,
            goal = manifest.goal,
            synthetic = manifest.past().is_none(),
            split = manifest.split.name(),
            "use" = purpose.name(),
            "case.opened"
        );
        Ok((manifest, written))
    }

    pub(crate) fn read_all(root: &Path) -> anyhow::Result<BTreeMap<String, Manifest>> {
        let dir = root.join(CASES_DIR);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot list {}", dir.display()));
            }
        };
        let mut manifests = BTreeMap::new();
        for entry in entries {
            let name = entry
                .with_context(|| format!("cannot list {}", dir.display()))?
                .file_name();
            if let Some(id) = name.to_string_lossy().strip_suffix(".toml") {
                manifests.insert(id.to_owned(), Manifest::read(root, id)?);
            }
        }
        Ok(manifests)
    }

    fn read(root: &Path, id: &str) -> anyhow::Result<Manifest> {
        Manifest::as_written(root, id).map(|(manifest, _)| manifest)
    }

    pub(crate) fn unused_path(root: &Path, id: &str) -> anyhow::Result<PathBuf> {
        let path = path_of(root, id)?;
        if path.symlink_metadata().is_ok() {
            return Err(already_exists(&path));
        }
        Ok(path)
    }

    pub(crate) fn write_new(path: &Path, text: &str) -> anyhow::Result<()> {
        let cannot = || format!("cannot write {}", path.display());
        let directory = path.parent().with_context(cannot)?;
        std::fs::create_dir_all(directory).with_context(cannot)?;
        let partial = tempfile::Builder::new()
            .permissions(Permissions::from_mode(READ_AND_WRITTEN_AS_THE_UMASK_ALLOWS))
            .tempfile_in(directory)
            .with_context(cannot)?;
        std::fs::write(partial.path(), text).with_context(cannot)?;
        match partial.persist_noclobber(path) {
            Ok(_) => Ok(()),
            Err(failed) if failed.error.kind() == ErrorKind::AlreadyExists => {
                Err(already_exists(path))
            }
            Err(failed) => Err(failed).with_context(cannot),
        }
    }

    pub(crate) fn as_written(root: &Path, id: &str) -> anyhow::Result<(Manifest, Written)> {
        let path = path_of(root, id)?;
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read the case {id} at {}", path.display()))?;
        let manifest = Manifest::described_by(id, &text)
            .with_context(|| format!("{} does not describe a case", path.display()))?;
        manifest.refuse_goal_that_is_no_key(id)?;
        if let Some(answer) = &manifest.recorded_answer {
            answer
                .refuse_blank()
                .with_context(|| format!("cannot use {} ({id})", manifest.title))?;
        }
        let id = id.to_owned();
        Ok((manifest, Written { id, path, text }))
    }

    pub(crate) fn refuse_goal_that_is_no_key(&self, id: &str) -> anyhow::Result<()> {
        ensure!(
            !self.goal.is_empty() && !self.goal.contains(char::is_whitespace),
            "{} ({id}) has the goal {:?}: write the key of its issue's parent, or its unit's own key when the issue has no parent; a synthetic case may have any word",
            self.title,
            self.goal
        );
        Ok(())
    }

    pub(crate) fn refuse_short_revisions(&self) -> anyhow::Result<()> {
        let sealed = self
            .sealed_check
            .as_ref()
            .and_then(|sealed| sealed.revision.as_ref())
            .map(|revision| ("sealed_check.revision", revision));
        let past = self.past();
        for (field, revision) in past
            .map(|past| ("base", &past.base))
            .into_iter()
            .chain(past.and_then(|past| Some(("landed", past.landed.as_ref()?))))
            .chain(sealed)
        {
            ensure!(
                is_full_revision(revision),
                "its {field} is {revision:?}: write the full commit id, as git rev-parse prints it"
            );
        }
        Ok(())
    }
}

fn path_of(root: &Path, id: &str) -> anyhow::Result<PathBuf> {
    ensure!(
        is_case_id(id),
        "{id:?} is not a case id: use lowercase letters, digits and dashes, starting with a letter or digit"
    );
    Ok(root.join(CASES_DIR).join(format!("{id}.toml")))
}

fn already_exists(path: &Path) -> anyhow::Error {
    anyhow::anyhow!(
        "{} already exists: choose another id, or remove the file to cut the case again",
        path.display()
    )
}

fn is_case_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn is_full_revision(text: &str) -> bool {
    matches!(text.len(), 40 | 64)
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

#[cfg(test)]
mod tests {
    use super::{Manifest, is_case_id, is_full_revision};

    #[test]
    fn a_case_id_is_one_plain_file_stem() {
        for good in ["login-timeout", "a1", "9"] {
            assert!(is_case_id(good), "{good}");
        }
        for bad in ["", "-a", "../a", "a/b", "A", "a.b"] {
            assert!(!is_case_id(bad), "{bad}");
        }
    }

    #[test]
    fn a_case_of_past_work_that_names_a_gate_is_refused() {
        let past = "title = 'Greet'\nunit = 'issue:7'\ngoal = 'issue:7'\nattempt = 1\nbase = 'made-up'\nsplit = 'development'\n";
        assert!(Manifest::described_by("greet", past).is_ok());
        let gated = format!("{past}gate = ['sh', 'ready.sh']\n");
        let refused = Manifest::described_by("greet", &gated).map(drop);
        assert!(
            refused.is_err_and(|why| why.to_string().contains("it has gate: remove that")),
            "its trials would use the factory's gate and never say so"
        );
    }

    #[test]
    fn an_owner_choice_marks_a_synthetic_case_and_names_each_option_once() {
        let described = |of: &str, choice: &str| {
            let text = format!(
                "title = 'Greet'\n{of}goal = 'greet'\nsplit = 'development'\n[owner_choice]\n{choice}\n"
            );
            Manifest::described_by("greet", &text)
                .map(drop)
                .map_err(|why| why.to_string())
        };
        let synthetic = "synthetic = true\n";
        let two = "kind = 'unresolved'\noptions = ['wave', 'bow']";
        assert_eq!(described(synthetic, two), Ok(()));
        for kind in ["answered", "delegated"] {
            let marked = two.replace("unresolved", kind);
            assert_eq!(described(synthetic, &marked), Ok(()), "{kind}");
        }
        for options in ["[]", "['wave']", "['wave', 'wave ']", "['wave', ' ']"] {
            let refused = described(
                synthetic,
                &format!("kind = 'unresolved'\noptions = {options}"),
            );
            assert!(
                refused.is_err_and(|why| why.contains("at least two")),
                "{options}"
            );
        }
        for choice in [
            "options = ['wave', 'bow']",
            "kind = 'unresolved'",
            "kind = 'settled'\noptions = ['wave', 'bow']",
        ] {
            assert!(described(synthetic, choice).is_err(), "{choice}");
        }
        let past = "unit = 'issue:7'\nattempt = 1\nbase = 'made-up'\n";
        assert!(
            described(past, two).is_err_and(|why| why.contains("it has owner_choice: remove that")),
            "case list would read the journal and never show the mark"
        );
    }

    #[test]
    fn only_a_full_commit_id_is_a_revision() {
        assert!(is_full_revision(&"a1".repeat(20)));
        assert!(is_full_revision(&"a1".repeat(32)));
        for bad in ["main", "a1b2c3d", &"A1".repeat(20), &"g1".repeat(20)] {
            assert!(!is_full_revision(bad), "{bad}");
        }
    }
}
