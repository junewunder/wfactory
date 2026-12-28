use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use anyhow::Context;
use harness_file::FILE;
use lane::Git;
use machines::Machine;
use machines::file_trust::{Event, State};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::factories_here::KeptHere;
use crate::logging::GitTooOld;

mod shown;

pub(crate) use shown::command_in_words;

const DIR: &str = "trusted";
const RECORD: &str = "json";
const SIGNED_IN_TO_WITH_ALL_BEFORE_THE_HOST: &[&str] = &["http", "https", "ftp", "ftps"];
const USUAL_REMOTE: &str = "origin";
const GIT: Git<'static> = Git::limited_to(Duration::from_secs(60));

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WhyHeldBack {
    #[error("verify only reads the declarations")]
    Verifying,
    #[error("nobody has accepted the commands of this repository on this machine yet")]
    NeverAccepted,
    #[error("the remote of this clone has another URL than when its commands were accepted")]
    RemoteChanged,
    #[error(
        "this version of the file is not one the remote's default branch has had, and nobody has accepted it here"
    )]
    OtherVersion,
    #[error("whether they were accepted cannot be told: {0}")]
    Unreadable(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stands {
    Accepted,
    HeldBack(WhyHeldBack),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Remote {
    url: String,
    branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    #[serde(serialize_with = "named", deserialize_with = "by_name")]
    state: State,
    clone: PathBuf,
    remote: Option<Remote>,
    versions: Vec<String>,
    last: Option<String>,
}

fn named<S: Serializer>(state: &State, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(state)
}

fn by_name<'de, D: Deserializer<'de>>(deserializer: D) -> Result<State, D::Error> {
    let name = String::deserialize(deserializer)?;
    State::from_str(&name).map_err(serde::de::Error::custom)
}

pub struct FileTrust {
    top: PathBuf,
    kept_in: PathBuf,
    record: Record,
    remote_name: Option<String>,
    remote: Option<Remote>,
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn clone_of(top: &Path) -> anyhow::Result<PathBuf> {
    let common = GIT.run(
        top,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    PathBuf::from(common)
        .canonicalize()
        .map_err(|error| match GitTooOld::in_checkout(top) {
            Some(old) => old.into(),
            None => error.into(),
        })
}

fn record_of(clone: &Path) -> anyhow::Result<PathBuf> {
    let kept = KeptHere::of_this_process()
        .context("HOME is not set to an absolute path, and what a person accepted is kept there")?;
    let name = digest(clone.as_os_str().as_bytes());
    Ok(kept.dir.join(DIR).join(name).with_extension(RECORD))
}

fn read(kept_in: &Path, clone: &Path) -> anyhow::Result<Record> {
    let unread = || format!("cannot read {}", kept_in.display());
    match std::fs::read(kept_in) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Record {
            state: State::INITIAL,
            clone: clone.to_path_buf(),
            remote: None,
            versions: Vec::new(),
            last: None,
        }),
        text => serde_json::from_slice(&text.with_context(unread)?).with_context(unread),
    }
}

fn answer(top: &Path, args: &[&str]) -> anyhow::Result<Option<String>> {
    let ran = GIT.ran(top, args)?;
    let printed = ran.stdout.trim_end().to_owned();
    Ok((ran.code == Some(0) && !printed.is_empty()).then_some(printed))
}

fn as_recorded(url: &str) -> String {
    let Some((before, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let scheme = before.rsplit("::").next().unwrap_or(before);
    let is_a_scheme = |it: char| it.is_ascii_alphanumeric() || "+.-".contains(it);
    if !scheme.chars().all(is_a_scheme) {
        return url.to_owned();
    }
    let is_all_a_sign_in = SIGNED_IN_TO_WITH_ALL_BEFORE_THE_HOST
        .iter()
        .any(|web| scheme.eq_ignore_ascii_case(web));
    let ends_the_host: &[char] = if is_all_a_sign_in {
        &['/', '?', '#']
    } else {
        &['/']
    };
    let host_ends = rest.find(ends_the_host).unwrap_or(rest.len());
    let Some(at) = rest[..host_ends].rfind('@') else {
        return url.to_owned();
    };
    let (signed_in_as, host) = (&rest[..at], &rest[at + 1..]);
    if is_all_a_sign_in {
        return format!("{before}://{host}");
    }
    let user = signed_in_as.split(':').next().unwrap_or_default();
    format!("{before}://{user}@{host}")
}

fn remote_in(top: &Path) -> anyhow::Result<Option<(String, Remote)>> {
    let listed = GIT.run(top, &["remote"])?;
    let names: Vec<&str> = listed.lines().collect();
    let usual = names.iter().find(|name| **name == USUAL_REMOTE);
    let only = names.first().filter(|_| names.len() == 1);
    let Some(name) = usual.or(only) else {
        return Ok(None);
    };
    let url = GIT.run(top, &["remote", "get-url", "--", name])?;
    let followed = format!("refs/remotes/{name}/");
    let head = answer(
        top,
        &["symbolic-ref", "--quiet", &format!("{followed}HEAD")],
    )?;
    let branch = head.and_then(|head| Some(head.strip_prefix(&followed)?.to_owned()));
    let url = as_recorded(&url);
    Ok(Some(((*name).to_owned(), Remote { url, branch })))
}

impl FileTrust {
    pub fn stands_of(top: &Path, text: &str) -> Stands {
        FileTrust::of(top)
            .and_then(|trust| trust.stands(text))
            .unwrap_or_else(|error| Stands::HeldBack(WhyHeldBack::Unreadable(format!("{error:#}"))))
    }

    pub fn of(top: &Path) -> anyhow::Result<FileTrust> {
        let clone = clone_of(top)?;
        let kept_in = record_of(&clone)?;
        let (remote_name, remote) = remote_in(top)?.unzip();
        Ok(FileTrust {
            top: top.to_path_buf(),
            record: read(&kept_in, &clone)?,
            kept_in,
            remote_name,
            remote,
        })
    }

    pub(crate) fn records_in(dir: &Path) -> PathBuf {
        dir.join(DIR)
    }

    pub(crate) fn is_record(path: &Path) -> bool {
        path.extension().is_some_and(|ext| ext == RECORD)
            && std::fs::read(path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok())
                .and_then(|record| record_of(&record.clone).ok())
                .is_some_and(|expected| expected == path)
    }

    pub fn kept_for(top: &Path) -> anyhow::Result<Option<PathBuf>> {
        let Some(_) = KeptHere::of_this_process() else {
            return Ok(None);
        };
        Ok(Some(record_of(&clone_of(top)?)?).filter(|file| file.exists()))
    }

    pub fn asks_the_remote_for_its_branch(&mut self) {
        let Some((name, remote)) = self.remote_name.as_ref().zip(self.remote.as_mut()) else {
            return;
        };
        if remote.branch.is_some() {
            return;
        }
        let asked = answer(&self.top, &["ls-remote", "--symref", "--", name, "HEAD"]);
        remote.branch = asked.ok().flatten().and_then(|said| {
            said.lines()
                .find_map(|line| {
                    line.strip_prefix("ref: refs/heads/")?
                        .strip_suffix("\tHEAD")
                })
                .map(str::to_owned)
        });
    }

    pub fn stands(&self, text: &str) -> anyhow::Result<Stands> {
        if self.record.state == State::NotAccepted {
            return Ok(Stands::HeldBack(WhyHeldBack::NeverAccepted));
        }
        if !self.has_the_url_accepted() {
            return Ok(Stands::HeldBack(WhyHeldBack::RemoteChanged));
        }
        let is_accepted = self.record.versions.contains(&digest(text.as_bytes()))
            || (self.record.state == State::DefaultBranchAccepted
                && self.has_been_on(self.accepted_branch(), text)?);
        Ok(if is_accepted {
            Stands::Accepted
        } else {
            Stands::HeldBack(WhyHeldBack::OtherVersion)
        })
    }

    pub fn has_more_to_accept(&self) -> bool {
        self.record.state == State::VersionsAccepted && self.branch_now().is_some()
    }

    fn has_the_url_accepted(&self) -> bool {
        let url = |remote: &Option<Remote>| remote.as_ref().map(|remote| remote.url.clone());
        url(&self.record.remote) == url(&self.remote)
    }

    fn accepted_branch(&self) -> Option<&str> {
        self.record.remote.as_ref()?.branch.as_deref()
    }

    fn branch_now(&self) -> Option<&str> {
        self.remote.as_ref()?.branch.as_deref()
    }

    fn is_of_another_remote(&self) -> bool {
        let branches = self.accepted_branch().zip(self.branch_now());
        self.record.state != State::NotAccepted
            && (!self.has_the_url_accepted()
                || branches.is_some_and(|(accepted, now)| accepted != now))
    }

    fn as_fetched(&self, branch: Option<&str>) -> Option<String> {
        let name = self.remote_name.as_ref()?;
        Some(format!("refs/remotes/{name}/{}", branch?))
    }

    fn has_been_on(&self, branch: Option<&str>, text: &str) -> anyhow::Result<bool> {
        let Some(followed) = self.as_fetched(branch) else {
            return Ok(false);
        };
        let top = &self.top;
        if answer(top, &["rev-parse", "--verify", "--quiet", &followed])?.is_none() {
            return Ok(false);
        }
        let blob = GIT.bytes(
            top,
            &["hash-object", "--no-filters", "--stdin"],
            Some(text.as_bytes()),
        )?;
        let blob = String::from_utf8(blob)?.trim_end().to_owned();
        let newest = format!("{followed}:{FILE}");
        if answer(top, &["rev-parse", "--verify", "--quiet", &newest])?.as_ref() == Some(&blob) {
            return Ok(true);
        }
        let changed_it = GIT.bytes(
            top,
            &["rev-list", "--first-parent", &followed, "--", FILE],
            None,
        )?;
        let versions = GIT.bytes(
            top,
            &[
                "diff-tree",
                "--stdin",
                "--raw",
                "--no-abbrev",
                "--no-renames",
                "--no-commit-id",
                "--root",
                "-m",
                "--",
                FILE,
            ],
            Some(&changed_it),
        )?;
        let versions = String::from_utf8_lossy(&versions);
        Ok(versions
            .lines()
            .any(|line| line.split_whitespace().nth(3) == Some(&blob)))
    }

    fn on_the_branch_now(&self) -> anyhow::Result<Option<String>> {
        let Some(followed) = self.as_fetched(self.accepted_branch()) else {
            return Ok(None);
        };
        let newest = format!("{followed}:{FILE}");
        let ran = GIT.ran(&self.top, &["cat-file", "blob", &newest])?;
        Ok((ran.code == Some(0)).then_some(ran.stdout))
    }

    pub fn accept(&mut self, text: &str) -> anyhow::Result<()> {
        if self.is_of_another_remote() {
            self.record.remote = None;
            self.record.versions.clear();
            self.record.last = None;
            self.moves(Event::RemoteChanges)?;
        }
        if self.accepted_branch().is_none() {
            self.record.remote = self.remote.clone();
        }
        if self.accepted_branch().is_some() && self.record.state != State::DefaultBranchAccepted {
            self.moves(Event::AcceptDefaultBranch)?;
        }
        self.record.last = Some(text.to_owned());
        let version = digest(text.as_bytes());
        if !self.record.versions.contains(&version) {
            self.record.versions.push(version);
        }
        self.moves(Event::AcceptVersion)
    }

    fn moves(&mut self, event: Event) -> anyhow::Result<()> {
        let from = self.record.state;
        let to = machines::step(from, event)?;
        self.record.state = to;
        let folder = self.kept_in.parent().unwrap_or(&self.kept_in);
        let unwritten = || format!("cannot write {}", self.kept_in.display());
        std::fs::create_dir_all(folder).with_context(unwritten)?;
        let partial = tempfile::NamedTempFile::new_in(folder).with_context(unwritten)?;
        serde_json::to_writer(&partial, &self.record)?;
        partial.persist(&self.kept_in).with_context(unwritten)?;
        tracing::info!(
            name: "file_trust.moved",
            machine = State::NAME,
            from = %from,
            event = %event,
            to = %to,
            clone = %self.record.clone.display(),
            remote = self.record.remote.as_ref().map(|remote| remote.url.as_str()),
            branch = self.accepted_branch(),
            version = self.record.versions.last(),
            "file_trust.moved"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::as_recorded;

    #[test]
    fn a_recorded_url_has_no_secret_and_still_tells_repositories_apart() {
        for (url, recorded) in [
            ("https://a:t0ken@git.example/x", "https://git.example/x"),
            ("https://t0ken@git.example/x", "https://git.example/x"),
            ("hg::HTTPS://t0ken@git.example", "hg::HTTPS://git.example"),
            (
                "ssh://alice:pw@git.example/~/x",
                "ssh://alice@git.example/~/x",
            ),
            (
                "git+ssh://bob@git.example/~/x",
                "git+ssh://bob@git.example/~/x",
            ),
            ("cloud::region-1://team@x", "cloud::region-1://team@x"),
        ] {
            assert_eq!(as_recorded(url), recorded);
        }
        for whole in [
            "https://other.example?@git.example/x",
            "https://other.example#@git.example/x",
            "https://git.example/x@2",
            "alice@git.example:x",
            "alice@git.example:a://b:c@d",
            "/made-up/a@b",
        ] {
            assert_eq!(as_recorded(whole), whole);
        }
    }
}
