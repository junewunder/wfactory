use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};

use crate::BesideCode;
use crate::apps::{APPS, Place};
use crate::paths::{TOP, above, below, inside};

const AGENT_FOLDERS: &[&str] = &[".agents", ".claude", ".codex", ".cursor"];
const LINKS_THROUGH_LINKS: usize = 4;

pub enum Real {
    File(String),
    Outside,
    NoFile,
}

pub struct Files {
    top: PathBuf,
    names: BTreeSet<String>,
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
        let names = listed
            .split(|byte| *byte == 0)
            .filter(|name| !name.is_empty())
            .map(|name| String::from_utf8_lossy(name).into_owned())
            .collect();
        let mut files = Files { top, names };
        files.add_what_linked_folders_hold();
        files.add_fixed_names_git_ignores();
        Ok(files)
    }

    pub fn that_may_be_about(top: &Path, changed: &[&str]) -> Files {
        let folders: BTreeSet<&str> = changed.iter().flat_map(|path| above(path)).collect();
        let mut files = Files {
            top: top.to_path_buf(),
            names: BTreeSet::new(),
        };
        for row in APPS.iter().flat_map(|rules| rules.rows) {
            for folder in &folders {
                match row.place {
                    Place::Named(name) => {
                        let name = inside(folder, name);
                        if files.has(&name) {
                            files.names.insert(name);
                        }
                    }
                    Place::Under { folder: rules, .. } => {
                        files.add_all_in(&inside(folder, rules), &mut BTreeSet::new());
                    }
                    Place::SkillsIn { .. } => {}
                }
            }
        }
        files
    }

    fn add_all_in(&mut self, folder: &str, seen: &mut BTreeSet<PathBuf>) {
        let path = self.top.join(folder);
        let Ok(real) = path.canonicalize() else {
            return;
        };
        let holds_this_folder = real != path && path.starts_with(&real);
        if holds_this_folder || !real.starts_with(&self.top) || !seen.insert(real) {
            return;
        }
        for entry in path.read_dir().into_iter().flatten().flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let name = inside(folder, &name);
            if entry.path().is_dir() {
                self.add_all_in(&name, seen);
            } else {
                self.names.insert(name);
            }
        }
    }

    pub fn leave_out_rules_git_ignores(
        &self,
        found: &mut Vec<(BesideCode, &str)>,
    ) -> anyhow::Result<()> {
        let is_under_a_rules_folder = |path: &str| {
            APPS.iter()
                .filter_map(|rules| rules.row_for(path))
                .any(|(row, _)| matches!(row.place, Place::Under { .. }))
        };
        let mut args = vec![
            "--literal-pathspecs",
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
        ];
        let options = args.len();
        args.extend(
            found
                .iter()
                .map(|(it, _)| it.path.as_str())
                .filter(|path| is_under_a_rules_folder(path)),
        );
        if args.len() == options {
            return Ok(());
        }
        let listed = git(&self.top, &args)?;
        let seen: BTreeSet<&[u8]> = listed.split(|byte| *byte == 0).collect();
        found.retain(|(it, _)| {
            !is_under_a_rules_folder(&it.path) || seen.contains(it.path.as_bytes())
        });
        Ok(())
    }

    pub fn top(&self) -> &Path {
        &self.top
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }

    pub fn has(&self, name: &str) -> bool {
        self.top.join(name).is_file()
    }

    pub fn real(&self, name: &str) -> Result<Real, String> {
        self.real_at(&self.top.join(name))
    }

    pub fn real_at(&self, path: &Path) -> Result<Real, String> {
        let real = match path.canonicalize() {
            Ok(real) => real,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Real::NoFile),
            Err(error) => return Err(error.to_string()),
        };
        if !real.is_file() {
            return Ok(Real::NoFile);
        }
        Ok(match real.strip_prefix(&self.top) {
            Ok(inside) => Real::File(inside.to_string_lossy().into_owned()),
            Err(_) => Real::Outside,
        })
    }

    pub fn text(&self, name: &str) -> Result<String, String> {
        let bytes = std::fs::read(self.top.join(name)).map_err(|error| error.to_string())?;
        let text = String::from_utf8(bytes).map_err(|_| String::from("it is not UTF-8 text"))?;
        Ok(match text.strip_prefix('\u{feff}') {
            Some(text) => text.to_owned(),
            None => text,
        })
    }

    fn add_what_linked_folders_hold(&mut self) {
        let mut links: Vec<String> = self.linked_folders(&self.names);
        for _ in 0..LINKS_THROUGH_LINKS {
            let mut added = BTreeSet::new();
            for link in links {
                let Some(target) = self.folder_linked_to(&link) else {
                    continue;
                };
                let held = self.names.iter().filter_map(|name| below(name, &target));
                added.extend(held.map(|held| inside(&link, held)));
                self.names.remove(&link);
            }
            links = self.linked_folders(&added);
            self.names.extend(added);
            if links.is_empty() {
                break;
            }
        }
    }

    fn linked_folders(&self, names: &BTreeSet<String>) -> Vec<String> {
        names
            .iter()
            .filter(|name| name.split('/').any(|part| AGENT_FOLDERS.contains(&part)))
            .filter(|name| self.folder_linked_to(name).is_some())
            .cloned()
            .collect()
    }

    fn folder_linked_to(&self, name: &str) -> Option<String> {
        let path = self.top.join(name);
        if !path.is_symlink() || !path.is_dir() {
            return None;
        }
        let real = path.canonicalize().ok()?;
        let real = real.strip_prefix(&self.top).ok()?.to_str()?;
        (!real.is_empty() && below(name, real).is_none()).then(|| real.to_owned())
    }

    fn add_fixed_names_git_ignores(&mut self) {
        let fixed_names: BTreeSet<&str> = APPS
            .iter()
            .flat_map(|rules| rules.rows)
            .filter_map(|row| row.place.name())
            .collect();
        let folders: BTreeSet<&str> = self
            .names
            .iter()
            .flat_map(|name| above(name))
            .chain([TOP])
            .collect();
        let found: Vec<String> = folders
            .into_iter()
            .flat_map(|folder| fixed_names.iter().map(|name| inside(folder, name)))
            .filter(|name| self.has(name))
            .collect();
        self.names.extend(found);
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
