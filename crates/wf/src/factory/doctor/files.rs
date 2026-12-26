use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use rustix::fs::Access;
use rustix::io::Errno;

use super::Stands;
use super::fix::Command;

const ASIDE: &str = "broken";

enum Refused {
    ByItsMode { owner: u32 },
    Otherwise(Stands),
}

fn refused(path: &Path, wanted: Access) -> Option<Refused> {
    let owner = match path.metadata() {
        Ok(metadata) => metadata.uid(),
        Err(error) => {
            return Some(Refused::Otherwise(Stands::unknown(format!(
                "cannot look at {}: {error}",
                path.display()
            ))));
        }
    };
    Some(match rustix::fs::access(path, wanted).err()? {
        Errno::ACCESS | Errno::PERM => Refused::ByItsMode { owner },
        Errno::ROFS => Refused::Otherwise(Stands::mended_by_hand(
            format!("{} is on a file system mounted read-only", path.display()),
            "mount it for writing, or name a state directory elsewhere with WF_STATE_DIR",
        )),
        other => Refused::Otherwise(Stands::unknown(format!(
            "cannot find out whether {} can be written: {other}",
            path.display()
        ))),
    })
}

pub(super) fn why_it_cannot_be_written(path: &Path) -> Option<Stands> {
    let mut wanted = Access::READ_OK | Access::WRITE_OK;
    if path.is_dir() {
        wanted |= Access::EXEC_OK;
    }
    let evidence = format!("this user cannot read and write {}", path.display());
    let user = rustix::process::geteuid().as_raw();
    Some(match refused(path, wanted)? {
        Refused::Otherwise(stands) => stands,
        Refused::ByItsMode { owner } if owner == user => {
            Stands::mended_by(evidence, Command::LetTheOwnerWrite(path.to_path_buf()))
        }
        Refused::ByItsMode { owner } => Stands::mended_by(
            format!("{evidence}, which belongs to user {owner}"),
            Command::GiveTo {
                user,
                path: path.to_path_buf(),
            },
        ),
    })
}

pub(super) fn why_it_cannot_be_made(folder: &Path, above: &Path) -> Option<Stands> {
    let evidence = format!(
        "there is no {} yet, and this user cannot make it in {}",
        folder.display(),
        above.display()
    );
    let elsewhere = "name a state directory elsewhere with WF_STATE_DIR";
    if !above.is_dir() {
        return Some(Stands::mended_by_hand(
            format!("{evidence}, which is not a directory"),
            elsewhere,
        ));
    }
    Some(match refused(above, Access::WRITE_OK | Access::EXEC_OK)? {
        Refused::Otherwise(stands) => stands,
        Refused::ByItsMode { .. } if refused(above, Access::EXEC_OK).is_some() => {
            Stands::mended_by_hand(format!("{evidence}, nor enter that"), elsewhere)
        }
        Refused::ByItsMode { .. } => Stands::mended_by(
            evidence,
            Command::MakeFor {
                user: rustix::process::geteuid().as_raw(),
                folder: folder.to_path_buf(),
            },
        ),
    })
}

pub(super) fn free_name_beside(path: &Path) -> PathBuf {
    let named = |ending: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(ending);
        PathBuf::from(name)
    };
    let numbered = (2..).map(|number| named(&format!(".{ASIDE}-{number}")));
    std::iter::once(named(&format!(".{ASIDE}")))
        .chain(numbered)
        .find(|name| name.symlink_metadata().is_err())
        .unwrap_or_else(|| named(&format!(".{ASIDE}")))
}

pub(super) fn git_can_restore(top: &Path, file: &str) -> Option<Command> {
    let listed = std::process::Command::new("git")
        .args(["--literal-pathspecs", "ls-files", "--error-unmatch", "--"])
        .arg(file)
        .current_dir(top)
        .stdin(Stdio::null())
        .output();
    listed
        .is_ok_and(|listed| listed.status.success())
        .then(|| Command::RestoreFile {
            top: top.to_path_buf(),
            file: file.to_owned(),
        })
}
