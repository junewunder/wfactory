mod files;
mod imports;
mod locks;
mod manifests;
mod versions;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use wf::hook::Event;

use super::{By, Called, Distance, Heard, Judged, Kind, paths};
use crate::guide::Guide;

pub use self::files::Files;
use self::versions::{Fit, Package};

pub const KIND: Kind = Kind {
    key: "uses",
    fault,
    may_call: |event| !called_for(event).is_empty(),
    called_for: |event| Ok(called_for(event)),
    reaches_a_lane: true,
    is_called_for_by_edits: true,
    is_called_for_by_commands_of_a_lane: false,
    judge,
};

fn fault(written: &str) -> Option<String> {
    Package::read(written).err()
}

fn packages_of(guide: &Guide) -> impl Iterator<Item = Package<'_>> {
    let written = guide.called_for_by(KIND.key).iter();
    written.filter_map(|written| Package::read(written).ok())
}

fn judge(guide: &Guide, heard: &Heard) -> Judged {
    let written = guide.called_for_by(KIND.key);
    let (changed, files) = match heard {
        Heard::Edit { path, files } => (std::slice::from_ref(path), files),
        Heard::Command { changes, files, .. } => (changes.as_slice(), files),
        Heard::Read(_) | Heard::Request(_) | Heard::Finish { .. } => {
            return Judged::HasNoSuchCue;
        }
    };
    if written.is_empty() {
        return Judged::HasNoSuchCue;
    }
    let mut in_another_version = Vec::new();
    for path in changed.iter().filter(|it| it.starts_with(guide.folder())) {
        for package in packages_of(guide) {
            if !files.use_there(path, &package) {
                continue;
            }
            let there = if package.has_a_version() {
                files.versions_there(path, package.name)
            } else {
                Vec::new()
            };
            let version_is_not_known = match package.fits(&there) {
                Fit::Yes => false,
                Fit::NotKnown => true,
                Fit::No => {
                    in_another_version.push(format!(
                        "{} uses {} {}, and it is about {}",
                        path.display(),
                        package.name,
                        there.join(", "),
                        package.written
                    ));
                    continue;
                }
            };
            return Judged::Calls {
                by: By::Uses {
                    package: package.written.to_owned(),
                    version_is_not_known,
                },
                distance: Distance::default(),
            };
        }
    }
    if in_another_version.is_empty() {
        Judged::DoesNot(format!(
            "no file changed here imports what its uses names, nor adds it to a manifest: {}",
            written.join(", ")
        ))
    } else {
        Judged::DoesNot(in_another_version.join("; "))
    }
}

fn called_for(event: &Event) -> Vec<Called> {
    paths::called_for_by_edits_of(event, paths::edited_in_our_trees(event), judge)
}

pub fn note_on(written: &str) -> String {
    let name = Package::read(written).map_or(written, |package| package.name);
    format!(
        "This was written for {written}, and no lock file here tells which version of {name} this code uses: check that before you follow it."
    )
}

#[derive(Default)]
pub struct Checked {
    pub gone: Vec<String>,
    pub not_known: Vec<(PathBuf, String)>,
}

pub fn versions_still_here(top: &Path, seen_by_git: &[PathBuf], guides: &[Guide]) -> Checked {
    let files = Files::as_they_stand(top);
    let mut checked = Checked::default();
    for guide in guides {
        for package in packages_of(guide).filter(Package::has_a_version) {
            let mut there = BTreeSet::new();
            let mut held_by = Vec::new();
            for lock in seen_by_git {
                let versions = files.versions_in(lock, guide.folder(), package.name);
                if !versions.is_empty() {
                    held_by.push(lock.display().to_string());
                }
                there.extend(versions);
            }
            let there: Vec<String> = there.into_iter().collect();
            match package.fits_one_of(&there) {
                Fit::Yes => {}
                Fit::NotKnown => checked
                    .not_known
                    .push((guide.file().to_path_buf(), package.written.to_owned())),
                Fit::No => checked.gone.push(format!(
                    "{}: it is about {}, a version the repo no longer has: {} has {}. Correct the guide and its version, or remove it",
                    guide.file().display(),
                    package.written,
                    held_by.join(", "),
                    there.join(", ")
                )),
            }
        }
    }
    checked
}
