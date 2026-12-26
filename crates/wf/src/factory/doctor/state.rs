use std::path::{Path, PathBuf};

use store::{NotOpened, OpenRunsBuild, OpenedBy, Store};

use super::files::{why_it_cannot_be_made, why_it_cannot_be_written};
use super::fix::{Command, OwnCommand};
use super::{Finding, Here, Stands};
use crate::commands::DATABASE_FILE;
use crate::logging::LOG_FILE;

const DAMAGED: &str = "damaged";

pub(super) struct StateDirectory;

impl Finding for StateDirectory {
    fn about(&self) -> &'static str {
        "state directory"
    }

    fn look(&self, here: &Here<'_>) -> Vec<Stands> {
        vec![match &here.state_dir {
            Ok(found) => of_the_directory(here, &found.dir),
            Err(why) => Stands::unknown(why.as_str()),
        }]
    }
}

fn of_the_directory(here: &Here<'_>, dir: &Path) -> Stands {
    let absolute = std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf());
    let dir = absolute.as_path();
    if dir.symlink_metadata().is_err() {
        let above = dir.ancestors().skip(1).find(|above| above.exists());
        return above
            .and_then(|above| why_it_cannot_be_made(dir, above))
            .unwrap_or_else(|| {
                Stands::working(format!(
                    "there is no {} yet, and the first command that needs it can make it",
                    dir.display()
                ))
            });
    }
    if !dir.is_dir() {
        return Stands::mended_by_hand(
            format!("{} is not a directory", dir.display()),
            "move it away, or name another state directory with WF_STATE_DIR",
        );
    }
    let kept = store_files(dir).into_iter().chain([dir.join(LOG_FILE)]);
    let refused = std::iter::once(dir.to_path_buf())
        .chain(kept.filter(|file| file.exists()))
        .find_map(|path| why_it_cannot_be_written(&path));
    if let Some(refused) = refused {
        return refused;
    }
    if !dir.join(DATABASE_FILE).exists() {
        return Stands::working(format!(
            "{} can be written and holds no store yet",
            dir.display()
        ));
    }
    of_the_store(here, dir)
}

fn store_files(dir: &Path) -> Vec<PathBuf> {
    ["", "-wal", "-shm"]
        .iter()
        .map(|part| dir.join(format!("{DATABASE_FILE}{part}")))
        .collect()
}

fn of_the_store(here: &Here<'_>, dir: &Path) -> Stands {
    let database = dir.join(DATABASE_FILE);
    let read = match schema_once_read(&database) {
        Err(Unread::Damaged(_)) => schema_once_read(&database),
        read => read,
    };
    let at = database.display();
    let understood = store::SCHEMA_VERSION;
    match read {
        Ok((schema, opened_by)) => stands_by(here, dir, schema, opened_by),
        Err(Unread::NoScratch(why)) => Stands::unknown(why),
        Err(Unread::Store(store::Error::SchemaTooNew { found, install, .. })) => {
            if let Some(of) = kept_build_that_opens(dir, &database) {
                return Stands::working(format!(
                    "{at} is at schema {found}, and this wf understands {understood}. Run {} is open on wf build {}, which answers in place of this one. Only a wf at schema {found} or newer opens the store itself",
                    of.run, of.build
                ));
            }
            let evidence = format!(
                "{at} is at schema {found}, which needs a newer wf than this one: it understands {understood}"
            );
            match &here.top {
                Some(top) if !here.factory.is_plain_wf() => Stands::mended_by(
                    format!(
                        "{evidence}. A newer build of {} made it so",
                        here.factory.name
                    ),
                    Command::Pull {
                        top: top.clone(),
                        remote: here.factory.remote.clone(),
                        branch: here.factory.branch.clone(),
                    },
                ),
                _ => Stands::mended_by(evidence, Command::InstallWf { install }),
            }
        }
        Err(Unread::Store(error @ store::Error::MovingBack)) => {
            Stands::mended_by(error.to_string(), here.own(OwnCommand::MoveTheRunBack))
        }
        Err(Unread::Damaged(why)) => Stands::mended_by(
            format!(
                "{at} is damaged: {why}. The fix keeps it aside, and the next command makes an empty store. Units and history come back only from a backup, with {}",
                here.own(OwnCommand::RestoreABackup)
            ),
            Command::MoveIntoANewFolder {
                files: store_files(dir)
                    .into_iter()
                    .filter(|file| file.exists())
                    .collect(),
                folder: free_folder_in(dir),
            },
        ),
        Err(Unread::Store(error)) => Stands::unknown(format!("{at} could not be read: {error}")),
    }
}

fn stands_by(here: &Here<'_>, dir: &Path, schema: i64, opened_by: OpenedBy) -> Stands {
    let at = dir.join(DATABASE_FILE);
    let at = at.display();
    let understood = store::SCHEMA_VERSION;
    let is_at = format!("{at} is at schema {schema}, and this wf understands {understood}");
    let moves_here = || here.own(OwnCommand::MoveTheRunToThisBuild);
    match opened_by {
        OpenedBy::ThisBuild if schema == understood => {
            Stands::working(format!("{at} is at schema {schema}, which this wf opens"))
        }
        OpenedBy::ThisBuild => Stands::working(format!(
            "{is_at} and moves the store to that once it opens it"
        )),
        OpenedBy::TheRunsBuild(of) if crate::run_image::kept(dir, &of.build).is_ok() => {
            Stands::working(format!(
                "{is_at}. Run {} is open on wf build {}, which answers in place of this one until {} moves the run here",
                of.run,
                of.build,
                moves_here()
            ))
        }
        OpenedBy::TheRunsBuild(of) => Stands::mended_by(
            format!(
                "{is_at}. Run {} is open on wf build {}, whose copy in the state directory is gone, so no build here opens the store",
                of.run, of.build
            ),
            moves_here(),
        ),
        OpenedBy::Neither(NotOpened { open_run, .. }) => Stands::mended_by(
            format!(
                "{is_at}. {} is open on another wf build that cannot open the store either",
                open_run.map_or_else(|| String::from("A run"), |run| format!("Run {run}"))
            ),
            moves_here(),
        ),
    }
}

fn kept_build_that_opens(dir: &Path, database: &Path) -> Option<OpenRunsBuild> {
    let scratch = tempfile::tempdir().ok()?;
    match store::opened_by_untouched(database, scratch.path()).ok()? {
        OpenedBy::TheRunsBuild(of) => crate::run_image::kept(dir, &of.build).is_ok().then_some(of),
        OpenedBy::ThisBuild | OpenedBy::Neither(_) => None,
    }
}

enum Unread {
    NoScratch(String),
    Damaged(String),
    Store(store::Error),
}

impl From<store::Error> for Unread {
    fn from(error: store::Error) -> Unread {
        if error.is_damage() {
            Unread::Damaged(error.to_string())
        } else {
            Unread::Store(error)
        }
    }
}

fn schema_once_read(database: &Path) -> Result<(i64, OpenedBy), Unread> {
    let scratch = tempfile::tempdir().map_err(|error| {
        Unread::NoScratch(format!(
            "the store is read through a temporary directory, and none can be made: {error}"
        ))
    })?;
    let untouched = Store::open_untouched(database, scratch.path())?;
    match untouched.damage()? {
        Some(why) => Err(Unread::Damaged(why)),
        None => Ok((untouched.schema, untouched.opened_by)),
    }
}

fn free_folder_in(dir: &Path) -> PathBuf {
    let first = dir.join(DAMAGED);
    std::iter::once(first.clone())
        .chain((2..).map(|number| dir.join(format!("{DAMAGED}-{number}"))))
        .find(|folder| folder.symlink_metadata().is_err())
        .unwrap_or(first)
}
