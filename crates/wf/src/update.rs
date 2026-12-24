use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use toml::{Table, Value};

use crate::checks::short;
use crate::install::without_a_sign_in;
use crate::output::Render;

const KEPT_FILE: &str = "wf-behind.json";
const ASKING_LIMIT: Duration = Duration::from_secs(300);
const PACKAGE: &str = "wf";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Pin {
    repository: String,
    revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    Folder(String),
    Commit(Pin),
}

fn table_in(path: &Path) -> anyhow::Result<Table> {
    let cannot = || format!("cannot read {}", path.display());
    std::fs::read_to_string(path)
        .with_context(cannot)?
        .parse()
        .with_context(cannot)
}

fn without_dots(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                plain.pop();
            }
            Component::CurDir => {}
            other => plain.push(other),
        }
    }
    plain
}

fn workspace_of(top: &Path, manifest: &str, own: &Table) -> anyhow::Result<Table> {
    if own.contains_key("workspace") {
        return Ok(own.clone());
    }
    let crate_dir = top.join(manifest).parent().map(Path::to_path_buf);
    let crate_dir = crate_dir.unwrap_or_else(|| top.to_path_buf());
    let named = own
        .get("package")
        .and_then(|package| package.get("workspace"))
        .and_then(Value::as_str);
    if let Some(named) = named {
        return table_in(&without_dots(&crate_dir.join(named)).join("Cargo.toml"));
    }
    let above = crate_dir
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(top))
        .map(|dir| dir.join("Cargo.toml"))
        .filter(|path| path.is_file());
    for path in above {
        let table = table_in(&path)?;
        if table.contains_key("workspace") {
            return Ok(table);
        }
    }
    bail!(
        "{manifest} inherits dependencies from a workspace, and no Cargo.toml above it in this checkout has one"
    )
}

fn dependencies(manifest: &Table) -> impl Iterator<Item = (&String, &Value)> {
    let for_targets = manifest
        .get("target")
        .and_then(Value::as_table)
        .into_iter()
        .flat_map(Table::values)
        .filter_map(|target| target.get("dependencies"));
    manifest
        .get("dependencies")
        .into_iter()
        .chain(for_targets)
        .filter_map(Value::as_table)
        .flatten()
}

fn inherits(dependency: &Value) -> bool {
    dependency.get("workspace").and_then(Value::as_bool) == Some(true)
}

impl Source {
    fn read(top: &Path, manifest: &str) -> anyhow::Result<Source> {
        let own = table_in(&top.join(manifest))?;
        let workspace = if dependencies(&own).any(|(_, dependency)| inherits(dependency)) {
            workspace_of(top, manifest, &own)?
        } else {
            Table::new()
        };
        let shared = workspace
            .get("workspace")
            .and_then(|workspace| workspace.get("dependencies"));
        dependencies(&own)
            .filter_map(|(name, dependency)| {
                let written = if inherits(dependency) {
                    shared?.get(name)?
                } else {
                    dependency
                };
                let package = written.get("package").and_then(Value::as_str);
                (package.unwrap_or(name) == PACKAGE).then_some(written)
            })
            .map(|written| Source::of(manifest, written))
            .next()
            .with_context(|| {
                format!("{manifest} has no dependency on {PACKAGE}, so it pins no commit of it")
            })?
    }

    fn of(manifest: &str, dependency: &Value) -> anyhow::Result<Source> {
        let field = |name: &str| dependency.get(name).and_then(Value::as_str);
        if let Some(folder) = field("path") {
            return Ok(Source::Folder(folder.to_owned()));
        }
        let Some(address) = field("git") else {
            bail!(
                "the dependency on {PACKAGE} that {manifest} builds with has neither git nor path, so it names no commit: write it with git = \"URL\" and rev = \"COMMIT\""
            );
        };
        let revision = field("rev")
            .filter(|rev| {
                (4..=64).contains(&rev.len()) && rev.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .with_context(|| {
                format!(
                    "the dependency on {PACKAGE} that {manifest} builds with is not pinned to one commit: give it rev = \"COMMIT\", with the commit's id"
                )
            })?;
        Ok(Source::Commit(Pin {
            repository: if address.starts_with("http") {
                without_a_sign_in(address)
            } else {
                address.to_owned()
            },
            revision: revision.to_ascii_lowercase(),
        }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dated {
    revision: String,
    date: Option<Timestamp>,
}

impl Dated {
    fn in_words(&self) -> String {
        match self.date {
            Some(date) => format!("{} of {}", short(&self.revision), minute(date)),
            None => short(&self.revision).to_owned(),
        }
    }
}

fn minute(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

fn counted(count: u64, one: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        many => format!("{many} {one}s"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stands {
    Newest,
    Behind { merges: u64, commits: u64 },
    NotHeld,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checked {
    checked_at: Timestamp,
    manifest: String,
    repository: String,
    pinned: Dated,
    newest: Dated,
    stands: Stands,
}

struct History {
    git: lane::Git<'static>,
    dir: tempfile::TempDir,
}

impl History {
    fn of_the_default_branch(repository: &str) -> anyhow::Result<History> {
        let history = History {
            git: lane::Git::limited_to(ASKING_LIMIT),
            dir: tempfile::tempdir().context("cannot make a folder for wf's history")?,
        };
        history
            .git
            .run(
                history.dir.path(),
                &[
                    "clone",
                    "--quiet",
                    "--bare",
                    "--single-branch",
                    "--no-tags",
                    "--filter=tree:0",
                    "--",
                    repository,
                    "wf.git",
                ],
            )
            .with_context(|| format!("cannot read the history of {repository}"))?;
        Ok(history)
    }

    fn lists(&self, args: &[&str]) -> anyhow::Result<String> {
        let args = [&["--git-dir=wf.git", "rev-list"], args].concat();
        Ok(self.git.run(self.dir.path(), &args)?)
    }

    fn commits(&self) -> anyhow::Result<Vec<Dated>> {
        self.lists(&["--timestamp", "HEAD"])?
            .lines()
            .map(|line| {
                let (seconds, revision) = line
                    .split_once(' ')
                    .with_context(|| format!("git rev-list --timestamp printed {line:?}"))?;
                Ok(Dated {
                    revision: revision.to_owned(),
                    date: Some(Timestamp::from_second(seconds.parse()?)?),
                })
            })
            .collect()
    }

    fn since(&self, pinned: &str, which: &[&str]) -> anyhow::Result<u64> {
        let range = format!("{pinned}..HEAD");
        let args = [&["--count"], which, &[range.as_str()]].concat();
        Ok(self.lists(&args)?.parse()?)
    }
}

impl Checked {
    fn asked(manifest: &str, pin: &Pin, checked_at: Timestamp) -> anyhow::Result<Checked> {
        let history = History::of_the_default_branch(&pin.repository)?;
        let commits = history.commits()?;
        let newest = commits
            .first()
            .with_context(|| format!("the default branch of {} is empty", pin.repository))?;
        let matching: Vec<&Dated> = commits
            .iter()
            .filter(|commit| commit.revision.starts_with(&pin.revision))
            .collect();
        let (pinned, stands) = match matching[..] {
            [] => (
                Dated {
                    revision: pin.revision.clone(),
                    date: None,
                },
                Stands::NotHeld,
            ),
            [pinned] if pinned == newest => (pinned.clone(), Stands::Newest),
            [pinned] => (
                pinned.clone(),
                Stands::Behind {
                    merges: history.since(&pinned.revision, &["--merges", "--first-parent"])?,
                    commits: history.since(&pinned.revision, &[])?,
                },
            ),
            _ => bail!(
                "{} commits of {} start with {}: give rev the whole id in the dependency on {PACKAGE} that {manifest} builds with",
                matching.len(),
                pin.repository,
                pin.revision
            ),
        };
        Ok(Checked {
            checked_at,
            manifest: manifest.to_owned(),
            repository: pin.repository.clone(),
            pinned,
            newest: newest.clone(),
            stands,
        })
    }

    fn keep(&self, state_dir: &Path) -> anyhow::Result<()> {
        let path = state_dir.join(KEPT_FILE);
        let cannot = || format!("cannot keep the answer in {}", path.display());
        let partial = tempfile::NamedTempFile::new_in(state_dir).with_context(cannot)?;
        std::fs::write(partial.path(), serde_json::to_vec(self)?).with_context(cannot)?;
        partial.persist(&path).with_context(cannot)?;
        Ok(())
    }

    fn kept(state_dir: &Path) -> anyhow::Result<Option<Checked>> {
        let path = state_dir.join(KEPT_FILE);
        let cannot = || format!("cannot read {}", path.display());
        match std::fs::read(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            read => Ok(Some(
                serde_json::from_slice(&read.with_context(cannot)?).with_context(cannot)?,
            )),
        }
    }

    fn is_about(&self, pin: &Pin) -> bool {
        self.repository == pin.repository && self.pinned.revision.starts_with(&pin.revision)
    }

    fn says(&self) -> String {
        let pinned = self.pinned.in_words();
        let newest = self.newest.in_words();
        match self.stands {
            Stands::Newest => format!("the pinned wf {pinned} is the newest"),
            Stands::Behind { merges, commits } => format!(
                "the pinned wf {pinned} is {} ({}) behind the newest, {newest}",
                counted(merges, "merge"),
                counted(commits, "commit")
            ),
            Stands::NotHeld => format!(
                "the pinned wf {pinned} is not on the default branch of {}, so how far it is behind the newest, {newest}, cannot be counted",
                self.repository
            ),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum Answer {
    NoPin { manifest: String, folder: String },
    Checked(Checked),
}

impl Answer {
    pub fn asked_now(
        top: &Path,
        manifest: &str,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
    ) -> anyhow::Result<Answer> {
        let pin = match Source::read(top, manifest)? {
            Source::Folder(folder) => {
                return Ok(Answer::NoPin {
                    manifest: manifest.to_owned(),
                    folder,
                });
            }
            Source::Commit(pin) => pin,
        };
        let checked = Checked::asked(manifest, &pin, clock())?;
        checked.keep(state_dir)?;
        Ok(Answer::Checked(checked))
    }
}

impl Render for Answer {
    fn human(&self) -> String {
        match self {
            Answer::NoPin { manifest, folder } => {
                format!("there is no pin: {manifest} builds wf from the folder {folder}")
            }
            Answer::Checked(checked) => checked.says(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct LastChecked {
    age_seconds: u64,
    #[serde(flatten)]
    checked: Checked,
}

impl LastChecked {
    pub fn behind(
        top: Option<&Path>,
        manifest: &str,
        state_dir: &Path,
        now: Timestamp,
    ) -> Option<LastChecked> {
        let checked = Checked::kept(state_dir).unwrap_or_else(|why| {
            tracing::warn!(name: "status.wf_behind_unknown", why = format!("{why:#}"), "status.wf_behind_unknown");
            None
        })?;
        let still_pinned = top.is_none_or(|top| {
            matches!(Source::read(top, manifest), Ok(Source::Commit(pin)) if checked.is_about(&pin))
        });
        (still_pinned && checked.stands != Stands::Newest).then(|| LastChecked {
            age_seconds: now
                .duration_since(checked.checked_at)
                .as_secs()
                .max(0)
                .unsigned_abs(),
            checked,
        })
    }

    pub fn line(&self) -> String {
        let age = i64::try_from(self.age_seconds).unwrap_or(i64::MAX);
        format!(
            "{}; checked {} ago, update --check asks again\n",
            self.checked.says(),
            lane::age_in_words(jiff::SignedDuration::from_secs(age))
        )
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Pin, Source};

    fn read(files: &[(&str, &str)]) -> Result<Source, String> {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap_or(Path::new("/"))).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Source::read(dir.path(), "harness/Cargo.toml").map_err(|why| format!("{why:#}"))
    }

    fn pinned(repository: &str, revision: &str) -> Result<Source, String> {
        Ok(Source::Commit(Pin {
            repository: repository.to_owned(),
            revision: revision.to_owned(),
        }))
    }

    #[test]
    fn the_pin_is_read_wherever_cargo_would_read_it() {
        let git = r#"{ git = "https://example.test/wf", rev = "85F72cd" }"#;
        let found = pinned("https://example.test/wf", "85f72cd");
        for own in [
            format!("[dependencies]\nclap = \"4\"\nwf = {git}"),
            String::from("[dependencies.wf]\ngit = \"https://example.test/wf\"\nrev = \"85f72cd\""),
            format!("[target.'cfg(unix)'.dependencies]\nwf = {git}"),
            String::from(
                "[dependencies]\nframework = { package = \"wf\", git = \"https://me:a-secret@example.test/wf\", rev = \"85f72cd\" }",
            ),
            format!("[workspace.dependencies]\nwf = {git}\n[dependencies]\nwf.workspace = true"),
        ] {
            assert_eq!(read(&[("harness/Cargo.toml", &own)]), found, "{own}");
        }
        let shared = format!("[workspace.dependencies]\nwf = {git}");
        let inherits = "[dependencies]\nwf.workspace = true";
        let above = [("harness/Cargo.toml", inherits), ("Cargo.toml", &shared)];
        assert_eq!(read(&above), found);
        let named = format!("[package]\nworkspace = \"../crates\"\n{inherits}");
        let beside = [
            ("harness/Cargo.toml", named.as_str()),
            ("crates/Cargo.toml", &shared),
        ];
        assert_eq!(read(&beside), found);
    }

    #[test]
    fn an_ssh_address_keeps_the_user_it_signs_in_as() {
        let own = "[dependencies]\nwf = { git = \"ssh://git@example.test/wf\", rev = \"85f72cd\" }";
        assert_eq!(
            read(&[("harness/Cargo.toml", own)]),
            pinned("ssh://git@example.test/wf", "85f72cd")
        );
    }

    #[test]
    fn a_wf_built_from_a_folder_has_no_pin_and_one_with_no_commit_is_told_how_to_name_it() {
        let read = |own: &str| read(&[("harness/Cargo.toml", own)]);
        assert_eq!(
            read("[dependencies]\nwf = { path = \"../crates/wf\" }"),
            Ok(Source::Folder(String::from("../crates/wf")))
        );
        for (own, fix) in [
            ("[dependencies]\nwf = \"1\"", "rev = \"COMMIT\""),
            (
                "[dependencies]\nwf = { git = \"https://example.test/wf\" }",
                "not pinned to one commit",
            ),
            (
                "[dependencies]\nwf = { git = \"https://example.test/wf\", branch = \"main\" }",
                "not pinned to one commit",
            ),
            ("[dependencies]\nclap = \"4\"", "no dependency on wf"),
            ("[dependencies]\nwf.workspace = true", "from a workspace"),
        ] {
            let refused = read(own).unwrap_err();
            assert!(refused.contains(fix), "{refused}");
        }
    }
}
