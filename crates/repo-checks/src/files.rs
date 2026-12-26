use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};

const NEVER_ENTERED: &[&str] = &["node_modules", "target"];

pub struct Files {
    top: PathBuf,
    names: BTreeSet<String>,
    unreadable_names: Vec<String>,
}

impl Files {
    pub fn of(folder: &Path) -> anyhow::Result<Files> {
        let answer = git(folder, &["rev-parse", "--show-toplevel"])?;
        let top = PathBuf::from(OsStr::from_bytes(
            answer.strip_suffix(b"\n").unwrap_or(&answer),
        ));
        let top = top
            .canonicalize()
            .with_context(|| format!("cannot open {}", top.display()))?;
        let listed = git(
            &top,
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
        )?;
        let mut files = Files {
            top,
            names: BTreeSet::new(),
            unreadable_names: Vec::new(),
        };
        for name in listed.split(|byte| *byte == 0) {
            let entered = !name
                .split(|byte| *byte == b'/')
                .any(|part| NEVER_ENTERED.iter().any(|never| never.as_bytes() == part));
            if name.is_empty() || !entered {
                continue;
            }
            match std::str::from_utf8(name) {
                Ok(name) => {
                    files.names.insert(name.to_owned());
                }
                Err(_) => files
                    .unreadable_names
                    .push(String::from_utf8_lossy(name).into_owned()),
            }
        }
        Ok(files)
    }

    pub fn top(&self) -> &Path {
        &self.top
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }

    pub fn unreadable_names(&self) -> &[String] {
        &self.unreadable_names
    }

    pub fn has(&self, name: &str) -> bool {
        self.names.contains(name)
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

fn git(folder: &Path, args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let mut command = Command::new("git");
    for variable in proof::POINTS_GIT_ELSEWHERE {
        command.env_remove(variable);
    }
    let output = command
        .args([
            "--no-pager",
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .current_dir(folder)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot run git in {}", folder.display()))?;
    if !output.status.success() {
        bail!(
            "git {} failed in {}: {}",
            args.join(" "),
            folder.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}
