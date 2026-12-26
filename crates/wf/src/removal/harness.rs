use std::path::{Path, PathBuf};

use anyhow::Context;
use lane::Git;
use os::DiskWalk;

use super::shown::{Item, Kind, Removal};
use crate::install::Install;

const GUIDES: &str = "guides";

pub(super) struct Harness {
    path: PathBuf,
}

impl Harness {
    pub(super) fn look(
        git: &Git<'_>,
        top: &Path,
        (install, has_guides): (Option<&Install>, bool),
        is_asked_for: bool,
        shown: &mut Removal,
        disk: &mut DiskWalk,
    ) -> anyhow::Result<Vec<Harness>> {
        let crate_folder = install
            .map(|install| Path::new(&install.manifest))
            .filter(|manifest| top.join(manifest).is_file())
            .and_then(Path::parent);
        let mut parts = Vec::new();
        match crate_folder {
            Some(folder) if folder.as_os_str().is_empty() => shown.stays.push(format!(
                "the factory's crate is the whole of {}: take its code out by hand",
                top.display()
            )),
            Some(folder) => parts.push(folder.to_owned()),
            None => {}
        }
        if has_guides {
            parts.push(PathBuf::from(GUIDES));
        }
        parts.push(PathBuf::from(harness_file::FILE));
        parts.retain(|part| top.join(part).symlink_metadata().is_ok());
        let mut goes = Vec::new();
        for part in parts {
            let path = top.join(&part);
            if !is_asked_for {
                shown.stays.push(format!(
                    "{} is your own work: --with-harness removes it too",
                    path.display()
                ));
                continue;
            }
            if let Some(changed) = not_committed(git, top, &part, install)? {
                shown.in_the_way.push(format!(
                    "{changed} is not committed, and --with-harness would remove it: commit it or remove it yourself"
                ));
            }
            if crate_folder == Some(&part) && is_named_in_the_workspace(top, &part) {
                shown.stays.push(format!(
                    "{} names {}: take it out by hand, or cargo fails there",
                    top.join("Cargo.toml").display(),
                    part.display()
                ));
            }
            shown.items.push(Item {
                kind: Kind::Harness,
                what: path.display().to_string(),
                used: Some(disk.measure(&path)),
            });
            goes.push(Harness { path });
        }
        Ok(goes)
    }

    pub(super) fn remove(&self) -> anyhow::Result<()> {
        let removed = if self.path.is_dir() && !self.path.is_symlink() {
            std::fs::remove_dir_all(&self.path)
        } else {
            std::fs::remove_file(&self.path)
        };
        removed.with_context(|| format!("cannot remove {}", self.path.display()))
    }
}

fn not_committed(
    git: &Git<'_>,
    top: &Path,
    part: &Path,
    install: Option<&Install>,
) -> anyhow::Result<Option<String>> {
    let part = part.to_string_lossy();
    let printed = git.bytes(
        top,
        &[
            "status",
            "--porcelain",
            "--no-renames",
            "--untracked-files=all",
            "-z",
            "--",
            &part,
        ],
        None,
    )?;
    let launchers = install.map(|install| install.launchers());
    Ok(String::from_utf8_lossy(&printed)
        .split_terminator('\0')
        .filter_map(|line| line.get(3..))
        .find(|file| {
            !launchers
                .iter()
                .flatten()
                .any(|launcher| launcher == Path::new(file))
        })
        .map(|file| top.join(file).display().to_string()))
}

fn is_named_in_the_workspace(top: &Path, folder: &Path) -> bool {
    std::fs::read_to_string(top.join("Cargo.toml"))
        .is_ok_and(|text| text.contains(&format!("\"{}\"", folder.display())))
}
