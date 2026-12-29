use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::bail;
use sha2::{Digest, Sha256};

use super::build::Executable;
use super::in_parallel;

const NOT_THERE: &str = "not there";

#[derive(Default)]
pub struct Digests(BTreeMap<PathBuf, Digested>);

#[derive(PartialEq, Eq)]
pub struct Checkout(BTreeMap<PathBuf, Digested>);

#[derive(Clone, PartialEq, Eq)]
struct Digested {
    of: Stamp,
    digest: String,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Stamp {
    inode: (u64, u64),
    length: u64,
    written: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    fn of(file: &Metadata) -> Stamp {
        Stamp {
            inode: (file.dev(), file.ino()),
            length: file.len(),
            written: (file.mtime(), file.mtime_nsec()),
            changed: (file.ctime(), file.ctime_nsec()),
        }
    }
}

impl Digests {
    fn read(&mut self, paths: BTreeSet<PathBuf>) -> BTreeMap<PathBuf, std::io::Error> {
        let mut kept = std::mem::take(&mut self.0);
        kept.retain(|path, digested| {
            std::fs::metadata(path).is_ok_and(|now| Stamp::of(&now) == digested.of)
        });
        let unread = paths
            .into_iter()
            .filter(|path| !kept.contains_key(path))
            .collect();
        let mut unreadable = BTreeMap::new();
        for (path, digested) in in_parallel(unread, |path| digest(path)) {
            match digested {
                Ok(digested) => {
                    kept.insert(path, digested);
                }
                Err(error) => {
                    unreadable.insert(path, error);
                }
            }
        }
        self.0 = kept;
        unreadable
    }

    fn of(&self, path: &Path) -> Option<&str> {
        Some(self.0.get(path)?.digest.as_str())
    }
}

impl Checkout {
    pub fn read(root: &Path, digests: &mut Digests) -> anyhow::Result<Checkout> {
        let files = files_of_the_checkout(root)?;
        let unreadable = digests.read(files.iter().cloned().collect());
        if !unreadable.is_empty() {
            let why: Vec<String> = unreadable
                .iter()
                .map(|(path, error)| why_it_has_no_digest(root, path, error))
                .collect();
            bail!(why.join("; "));
        }
        let digested = files.into_iter().map(|file| match digests.0.get(&file) {
            Some(digested) => Ok((file, digested.clone())),
            None => bail!("cannot read {}", file.display()),
        });
        Ok(Checkout(digested.collect::<anyhow::Result<_>>()?))
    }

    pub fn digests(&self) -> Digests {
        Digests(self.0.clone())
    }

    fn contents(&self) -> String {
        let mut contents = Sha256::new();
        for (file, digested) in &self.0 {
            contents.update(format!("file {file:?} {}\n", digested.digest));
        }
        format!("{:x}", contents.finalize())
    }
}

pub fn files_of_the_checkout(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let listed = crate::files::read_git(
        root,
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ],
    )?;
    let the_same_before_and_after_a_commit: BTreeSet<PathBuf> = listed
        .split(|byte| *byte == 0)
        .filter(|relative| !relative.is_empty())
        .map(|relative| root.join(OsStr::from_bytes(relative)))
        .filter(|path| path.symlink_metadata().is_ok())
        .collect();
    Ok(the_same_before_and_after_a_commit.into_iter().collect())
}

pub fn of<'a>(
    root: &Path,
    executables: impl IntoIterator<Item = &'a Executable>,
    written_by_build_scripts: &BTreeMap<PathBuf, BTreeSet<PathBuf>>,
    digests: &mut Digests,
) -> anyhow::Result<BTreeMap<PathBuf, String>> {
    let executables: Vec<&Executable> = executables.into_iter().collect();
    let files = files_of_the_checkout(root)?;
    let mut in_package: BTreeMap<&Path, Vec<&Path>> = BTreeMap::new();
    for executable in &executables {
        in_package
            .entry(executable.package())
            .or_insert_with_key(|package| {
                let within = files.iter().filter(|file| file.starts_with(package));
                within.map(PathBuf::as_path).collect()
            });
    }
    let written: BTreeMap<&Path, Vec<PathBuf>> = executables
        .iter()
        .filter_map(|executable| {
            let folders = written_by_build_scripts.get(&executable.path);
            let files = files_below(folders.into_iter().flatten()).ok()?;
            Some((executable.path.as_path(), files))
        })
        .collect();
    let programs = executables.iter().flat_map(|executable| {
        let handed = executable.programs.iter().map(|(_, path)| path.as_path());
        handed.chain([executable.path.as_path()])
    });
    digests.read(
        programs
            .chain(in_package.values().flatten().copied())
            .chain(written.values().flatten().map(PathBuf::as_path))
            .map(Path::to_path_buf)
            .collect(),
    );
    Ok(executables
        .into_iter()
        .filter_map(|executable| {
            let files = in_package.get(executable.package())?;
            let written = written.get(executable.path.as_path())?;
            let key = key(root, executable, files, written, digests)?;
            Some((executable.path.clone(), key))
        })
        .collect())
}

pub fn of_the_whole_checkout<'a>(
    root: &Path,
    executables: impl IntoIterator<Item = &'a Executable>,
    digests: &mut Digests,
) -> anyhow::Result<BTreeMap<PathBuf, String>> {
    let executables: Vec<&Executable> = executables.into_iter().collect();
    if executables.is_empty() {
        return Ok(BTreeMap::new());
    }
    let in_the_checkout = Checkout::read(root, digests)?.contents();
    Ok(executables
        .into_iter()
        .map(|executable| {
            let its_name_tells_the_compiler_and_features = &executable.path;
            let mut sees = Sha256::new();
            sees.update(format!(
                "tree {root:?}\ntest {:?} {its_name_tells_the_compiler_and_features:?}\ncheckout {in_the_checkout}\n",
                executable.source
            ));
            (executable.path.clone(), format!("{:x}", sees.finalize()))
        })
        .collect())
}

pub fn of_files(root: &Path, test: &str, run_by: &str, read: &[&str]) -> anyhow::Result<String> {
    let read_by_it = |file: &PathBuf| read.iter().any(|read| file.starts_with(root.join(read)));
    let files: BTreeSet<PathBuf> = files_of_the_checkout(root)?
        .into_iter()
        .filter(read_by_it)
        .collect();
    let mut sees = Sha256::new();
    sees.update(format!("tree {root:?}\ntest {test:?} {run_by:?}\n"));
    for file in files {
        let digested = digest(&file)?;
        sees.update(format!("file {file:?} {}\n", digested.digest));
    }
    Ok(format!("{:x}", sees.finalize()))
}

fn files_below<'a>(
    folders: impl IntoIterator<Item = &'a PathBuf>,
) -> std::io::Result<Vec<PathBuf>> {
    let mut waiting: Vec<PathBuf> = folders.into_iter().cloned().collect();
    let mut files = Vec::new();
    while let Some(folder) = waiting.pop() {
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            let of_its_kind = if entry.file_type()?.is_dir() {
                &mut waiting
            } else {
                &mut files
            };
            of_its_kind.push(entry.path());
        }
    }
    files.sort();
    Ok(files)
}

fn key(
    root: &Path,
    executable: &Executable,
    files: &[&Path],
    written: &[PathBuf],
    digests: &Digests,
) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let mut sees = begun(root, executable, digests)?;
    let mut add = |what: &str, name: &Path, digest: &str| {
        sees.update(format!("{what} {name:?} {digest}\n"));
    };
    for file in files {
        add("file", file, digests.of(file)?);
    }
    for file in written {
        add("written", file, digests.of(file)?);
    }
    Some(format!("{:x}", sees.finalize()))
}

fn begun(root: &Path, executable: &Executable, digests: &Digests) -> Option<Sha256> {
    let mut sees = Sha256::new();
    let mut add = |what: &str, name: &Path, digest: &str| {
        sees.update(format!("{what} {name:?} {digest}\n"));
    };
    add("tree", root, "");
    add("test", &executable.source, digests.of(&executable.path)?);
    for (name, path) in &executable.programs {
        add("program", Path::new(name), digests.of(path)?);
    }
    Some(sees)
}

fn why_it_has_no_digest(root: &Path, path: &Path, error: &std::io::Error) -> String {
    let shown = path.strip_prefix(root).unwrap_or(path).display();
    if error.kind() == ErrorKind::IsADirectory && path.is_symlink() {
        format!(
            "{shown} is a link to a directory, and a change to what is in there would go unseen, so link to each file you need instead"
        )
    } else {
        format!("cannot read {shown}: {error}")
    }
}

fn digest(path: &Path) -> std::io::Result<Digested> {
    let mut file = match File::open(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(Digested {
                of: Stamp::default(),
                digest: NOT_THERE.to_owned(),
            });
        }
        opened => opened?,
    };
    let metadata = file.metadata()?;
    let runs = metadata.permissions().mode() & 0o111 != 0;
    let mut contents = Sha256::new();
    std::io::copy(&mut file, &mut contents)?;
    Ok(Digested {
        of: Stamp::of(&metadata),
        digest: format!("{:x} {runs}", contents.finalize()),
    })
}
