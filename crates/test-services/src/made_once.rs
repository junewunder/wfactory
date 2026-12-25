use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

enum Kept {
    Folder,
    Link(PathBuf),
    File { mode: u32, bytes: Vec<u8> },
}

pub struct MadeOnce {
    made: OnceLock<Made>,
}

struct Made {
    at: [Vec<u8>; 2],
    kept: Vec<(PathBuf, Kept)>,
}

const ANYONE_MAY_RUN_IT: u32 = 0o111;
const HOLDS_THE_PATHS_OF_REMOTES: &str = "config";
const COMES_AND_GOES_AFTER_A_GIT_COMMAND_ENDED: &str = "maintenance.lock";
const NO_GIT_WORKS_ON_IN_THE_BACKGROUND: &[u8] = b"[maintenance]\n\tauto = false\n";

impl MadeOnce {
    pub const fn new() -> MadeOnce {
        MadeOnce {
            made: OnceLock::new(),
        }
    }

    pub fn put_in(&self, folder: &Path, make: impl FnOnce(&Path)) -> io::Result<()> {
        let made = self.made.get_or_init(|| read_what(make));
        for (path, kept) in &made.kept {
            let path = folder.join(path);
            match kept {
                Kept::Folder => fs::create_dir_all(path)?,
                Kept::Link(to) => symlink(to, path)?,
                Kept::File { mode, bytes } => {
                    if path.ends_with(HOLDS_THE_PATHS_OF_REMOTES) {
                        let mut config = made.moved_to(folder, bytes);
                        if path.with_file_name("objects").is_dir() {
                            config.extend_from_slice(NO_GIT_WORKS_ON_IN_THE_BACKGROUND);
                        }
                        fs::write(&path, config)?;
                    } else if mode & ANYONE_MAY_RUN_IT != 0 {
                        os::write_program_with_mode(&path, bytes, mode & 0o777)?;
                        continue;
                    } else {
                        fs::write(&path, bytes)?;
                    }
                    fs::set_permissions(&path, fs::Permissions::from_mode(*mode))?;
                }
            }
        }
        Ok(())
    }
}

impl Made {
    fn moved_to(&self, folder: &Path, bytes: &[u8]) -> Vec<u8> {
        let to = folder.as_os_str().as_bytes();
        let mut moved = Vec::with_capacity(bytes.len());
        let mut left = bytes;
        while let Some(first) = left.first() {
            if let Some(after) = self.at.iter().find_map(|at| left.strip_prefix(&at[..])) {
                moved.extend_from_slice(to);
                left = after;
            } else {
                moved.push(*first);
                left = &left[1..];
            }
        }
        moved
    }
}

impl Default for MadeOnce {
    fn default() -> MadeOnce {
        MadeOnce::new()
    }
}

#[expect(
    clippy::unwrap_used,
    reason = "a fixture that cannot be made fails its test"
)]
fn read_what(make: impl FnOnce(&Path)) -> Made {
    let made = tempfile::tempdir().unwrap();
    make(made.path());
    let mut kept = Vec::new();
    read_into(&mut kept, made.path(), Path::new("")).unwrap();
    kept.sort_by_key(|(_, kept)| !matches!(kept, Kept::Folder));
    let resolved = made.path().canonicalize().unwrap();
    Made {
        at: [&resolved, made.path()].map(|path| path.as_os_str().as_bytes().to_vec()),
        kept,
    }
}

fn read_into(found: &mut Vec<(PathBuf, Kept)>, top: &Path, folder: &Path) -> io::Result<()> {
    for entry in fs::read_dir(top.join(folder))? {
        let entry = entry?;
        let path = folder.join(entry.file_name());
        let what = entry.file_type()?;
        if what.is_dir() {
            found.push((path.clone(), Kept::Folder));
            read_into(found, top, &path)?;
        } else if what.is_symlink() {
            found.push((path, Kept::Link(fs::read_link(entry.path())?)));
        } else if path.extension().is_none_or(|ending| ending != "sample")
            && !path.ends_with(COMES_AND_GOES_AFTER_A_GIT_COMMAND_ENDED)
        {
            let mode = entry.metadata()?.permissions().mode();
            let bytes = fs::read(entry.path())?;
            found.push((path, Kept::File { mode, bytes }));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::MadeOnce;

    #[test]
    fn a_folder_is_made_once_and_each_copy_is_whole_and_its_own() {
        let once = MadeOnce::new();
        let made = Cell::new(0);
        let copy = || {
            let copy = tempfile::tempdir().unwrap();
            once.put_in(copy.path(), |folder| {
                made.set(made.get() + 1);
                fs::create_dir_all(folder.join("a/empty")).unwrap();
                os::write_program(folder.join("a/run"), "x").unwrap();
                symlink("a/run", folder.join("link")).unwrap();
                fs::write(folder.join("a/maintenance.lock"), "").unwrap();
                let remote = format!("url = {}/origin.git\n", folder.display());
                fs::write(folder.join("config"), &remote).unwrap();
                fs::create_dir_all(folder.join("origin.git/objects")).unwrap();
                fs::write(folder.join("origin.git/config"), &remote).unwrap();
            })
            .unwrap();
            copy
        };
        let (one, two) = (copy(), copy());
        assert_eq!(made.get(), 1);
        fs::write(one.path().join("a/run"), "changed").unwrap();
        let run = two.path().join("link");
        assert_eq!(fs::read_to_string(&run).unwrap(), "x");
        assert_eq!(
            fs::metadata(&run).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert!(two.path().join("a/empty").is_dir());
        assert!(
            !two.path().join("a/maintenance.lock").exists(),
            "a git that still works in the background holds this for a moment"
        );
        assert_eq!(
            fs::read_to_string(two.path().join("config")).unwrap(),
            format!("url = {}/origin.git\n", two.path().display())
        );
        assert_eq!(
            fs::read_to_string(two.path().join("origin.git/config")).unwrap(),
            format!(
                "url = {}/origin.git\n[maintenance]\n\tauto = false\n",
                two.path().display()
            ),
            "no git command in a copied repository leaves a process behind"
        );
    }
}
