use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::git;
use crate::whose::{self, LeftOut, Named, Why};

pub struct Files {
    top: PathBuf,
    names: BTreeSet<String>,
    not_on_disk: BTreeSet<String>,
    others: BTreeMap<String, Why>,
    left_out: Vec<LeftOut>,
    unreadable_names: Vec<String>,
}

pub struct ListedFiles(Files);

impl ListedFiles {
    pub(crate) fn all(&self) -> &Files {
        &self.0
    }

    pub fn own(&self) -> &BTreeSet<String> {
        &self.0.names
    }

    pub fn contains(&self, name: &str) -> bool {
        self.0.names.contains(name)
            || self.0.others.contains_key(name)
            || self.0.not_on_disk.contains(name)
    }
}

impl Files {
    pub fn of(folder: &Path, named: &Named) -> anyhow::Result<Files> {
        let answer = git::answer(folder, &["rev-parse", "--show-toplevel"])?;
        let top = PathBuf::from(OsStr::from_bytes(
            answer.strip_suffix(b"\n").unwrap_or(&answer),
        ));
        let top = top
            .canonicalize()
            .with_context(|| format!("cannot open {}", top.display()))?;
        let listed = git::answer(
            &top,
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
        )?;
        let listed: BTreeSet<&[u8]> = listed
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
            .collect();
        let listed: Vec<(&[u8], String)> = listed
            .into_iter()
            .map(|name| (name, String::from_utf8_lossy(name).into_owned()))
            .collect();
        let judged = whose::judge(&top, &listed, named)?;
        let mut files = Files {
            top,
            names: BTreeSet::new(),
            not_on_disk: BTreeSet::new(),
            others: BTreeMap::new(),
            left_out: judged.left_out,
            unreadable_names: Vec::new(),
        };
        for ((bytes, name), why) in listed.into_iter().zip(judged.others) {
            if let Some(why) = why {
                files.others.insert(name, why);
            } else if files.is_gone(bytes) {
                files.not_on_disk.insert(name);
            } else if std::str::from_utf8(bytes).is_ok() {
                files.names.insert(name);
            } else {
                files.unreadable_names.push(name);
            }
        }
        Ok(files)
    }

    fn is_gone(&self, name: &[u8]) -> bool {
        let path = self.top.join(OsStr::from_bytes(name));
        path.symlink_metadata().is_err_and(|error| {
            matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
        })
    }

    pub fn top(&self) -> &Path {
        &self.top
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }

    pub fn into_names(self) -> BTreeSet<String> {
        self.names
    }

    pub fn into_listed(self) -> ListedFiles {
        ListedFiles(self)
    }

    pub fn unreadable_names(&self) -> &[String] {
        &self.unreadable_names
    }

    pub fn not_on_disk(&self) -> usize {
        self.not_on_disk.len()
    }

    pub fn left_out(&self) -> &[LeftOut] {
        &self.left_out
    }

    pub fn marked(&self) -> impl Iterator<Item = (&str, &Why)> {
        self.others
            .iter()
            .filter(|(_, why)| matches!(why, Why::MarkedVendored | Why::MarkedGenerated))
            .map(|(name, why)| (name.as_str(), why))
    }

    pub fn has(&self, name: &str) -> bool {
        self.names.contains(name)
            || self.not_on_disk.contains(name)
            || self
                .others
                .get(name)
                .is_some_and(|why| *why != Why::InstalledOrBuilt)
    }

    pub fn holds(&self, path: &str) -> bool {
        let below = format!("{path}/");
        self.has(path) || self.names().any(|name| name.starts_with(&below))
    }

    pub fn is_there(&self, name: &str) -> bool {
        self.has(name) || self.top.join(name).exists()
    }

    pub fn real(&self, name: &str) -> Option<String> {
        let real = self.top.join(name).canonicalize().ok()?;
        Some(real.strip_prefix(&self.top).ok()?.to_str()?.to_owned())
    }

    pub fn text(&self, name: &str) -> Result<Option<String>, String> {
        let path = self.top.join(name);
        match path.symlink_metadata() {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        }
        let real = path
            .canonicalize()
            .map_err(|error| format!("cannot follow it: {error}"))?;
        let is_listed = real
            .strip_prefix(&self.top)
            .ok()
            .and_then(Path::to_str)
            .is_some_and(|real| self.has(real));
        if !is_listed {
            return Err(String::from(
                "it links to a file that is not one of the repository's own",
            ));
        }
        if !real.is_file() {
            return Err(String::from("it is not a file"));
        }
        let bytes = std::fs::read(&real).map_err(|error| error.to_string())?;
        let text = String::from_utf8(bytes)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
        Ok(Some(match text.strip_prefix('\u{feff}') {
            Some(text) => text.to_owned(),
            None => text,
        }))
    }
}
