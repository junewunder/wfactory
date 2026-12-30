use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::Context;
use os::Build;
use store::Store;

pub struct RunImage {
    path: PathBuf,
    partial: Option<tempfile::TempPath>,
    _lock: File,
}

#[cfg(not(test))]
pub fn copy(state_dir: &Path, build: &Build, exe: &Path, image: &Path) -> anyhow::Result<RunImage> {
    copy_of(state_dir, build, exe, image)
}

#[cfg(test)]
pub fn copy(state_dir: &Path, build: &Build, exe: &Path, image: &Path) -> anyhow::Result<RunImage> {
    let image = if image == Path::new(os::RUNNING_IMAGE) {
        os::executable()?
    } else {
        image.to_path_buf()
    };
    placed(state_dir, build, exe, |partial| {
        std::os::unix::fs::symlink(image, partial)
    })
}

pub fn copy_of(
    state_dir: &Path,
    build: &Build,
    exe: &Path,
    image: &Path,
) -> anyhow::Result<RunImage> {
    placed(state_dir, build, exe, |partial| {
        fs::copy(image, partial)?;
        fs::set_permissions(partial, fs::Permissions::from_mode(0o700))
    })
}

fn placed(
    state_dir: &Path,
    build: &Build,
    exe: &Path,
    place: impl FnOnce(&Path) -> std::io::Result<()>,
) -> anyhow::Result<RunImage> {
    let dir = state_dir.join("run");
    fs::create_dir_all(&dir)?;
    let dir = dir.canonicalize()?;
    let lock = File::open(&dir)?;
    lock.lock()?;
    let name = exe
        .file_name()
        .context("the factory executable needs a file name")?;
    let path = dir.join(build.hex()).join(name);
    let partial = dir.join(".partial");
    if let Err(error) = fs::remove_file(&partial)
        && error.kind() != ErrorKind::NotFound
    {
        return Err(error.into());
    }
    let partial = if fs::symlink_metadata(&path)
        .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o100 != 0)
        && Build::of_file(&path)? == *build
    {
        None
    } else {
        let partial = tempfile::TempPath::try_from_path(partial)?;
        place(&partial)
            .with_context(|| format!("cannot copy wf build {build} to {}", path.display()))?;
        Some(partial)
    };
    Ok(RunImage {
        path,
        partial,
        _lock: lock,
    })
}

impl RunImage {
    pub fn publish(&mut self) -> anyhow::Result<&Path> {
        if let Some(partial) = self.partial.take() {
            fs::create_dir_all(
                self.path
                    .parent()
                    .context("the run's copy needs a folder")?,
            )?;
            partial.persist(&self.path)?;
            tracing::info!(name: "up.copied", path = %self.path.display(), "up.copied");
        }
        Ok(&self.path)
    }
}

pub fn kept(state_dir: &Path, build: &Build) -> anyhow::Result<PathBuf> {
    let folder = state_dir.join("run").join(build.hex());
    let gone = || {
        format!(
            "the run's copy of wf build {build} is gone from {}",
            folder.display()
        )
    };
    let entries = match fs::read_dir(&folder) {
        Err(error) if error.kind() == ErrorKind::NotFound => anyhow::bail!(gone()),
        entries => entries.with_context(|| format!("cannot read {}", folder.display()))?,
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            return Ok(entry.path());
        }
    }
    anyhow::bail!(gone())
}

pub fn copies_newest_first(state_dir: &Path) -> Vec<PathBuf> {
    let folders = fs::read_dir(state_dir.join("run"))
        .into_iter()
        .flatten()
        .flatten();
    let copies = folders
        .filter_map(|folder| fs::read_dir(folder.path()).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path());
    crate::install::newest_first(copies)
}

pub fn holds(state_dir: &Path, exe: &Path) -> bool {
    matches!(
        (state_dir.join("run").canonicalize(), exe.canonicalize()),
        (Ok(dir), Ok(exe)) if exe.starts_with(&dir)
    )
}

pub fn tidy(state_dir: &Path, exe: &str, store: &Store, os: &os::Systemd) -> anyhow::Result<bool> {
    let dir = state_dir.join("run");
    let lock = File::open(&dir)?;
    lock.lock()?;
    if !os.service_starts(&crate::up::keeper_name(store)?, exe)? {
        return Ok(false);
    }
    let current = Build::running()?;
    let mut old = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && let Some(build) = Build::parse(&entry.file_name().to_string_lossy())
            && build != current
        {
            old.push((build, entry.path()));
        }
    }
    if old.is_empty() {
        return Ok(false);
    }
    let in_use = builds_in_use(store)?;
    let mut more = false;
    for (build, folder) in old {
        if in_use.contains(build.hex()) {
            more = true;
            continue;
        }
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                more |= !remove_unused(&entry.path(), &build)?;
            }
        }
        match fs::remove_dir(&folder) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::DirectoryNotEmpty => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(more)
}

fn builds_in_use(store: &Store) -> anyhow::Result<BTreeSet<String>> {
    let mut statement = store.sql()?.prepare(
        "SELECT DISTINCT json_extract(spec, '$.launched_by') FROM job
         WHERE ended_at IS NULL AND json_extract(spec, '$.launched_by') IS NOT NULL
           AND (tag LIKE 'run%.m%.n%' OR EXISTS (
             SELECT 1 FROM json_each(spec, '$.env_names') WHERE value = ?1
           ))",
    )?;
    Ok(statement
        .query_map([lane::WF_SUBMIT], |row| row.get(0))?
        .collect::<Result<_, _>>()?)
}

fn remove_unused(path: &Path, build: &Build) -> anyhow::Result<bool> {
    match File::options().write(true).open(path) {
        Ok(_unused) => {
            fs::remove_file(path)?;
            tracing::info!(name: "keeper.removed_copy", build = %build, path = %path.display(), "keeper.removed_copy");
            Ok(true)
        }
        Err(error) if error.kind() == ErrorKind::ExecutableFileBusy => Ok(false),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    use std::process::Command;

    use os::Build;

    use super::{copy_of, tidy};

    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "copies the running image from /proc/self/exe"
    )]
    fn up_copies_the_running_image_even_if_the_checkout_changed() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("factory");
        fs::write(&exe, b"another build").unwrap();
        let build = Build::running().unwrap();
        let running = Path::new(os::RUNNING_IMAGE);
        let mut copied = copy_of(dir.path(), &build, &exe, running).unwrap();
        let (running, copy) = (
            File::open(running).unwrap(),
            File::open(copied.publish().unwrap()).unwrap(),
        );
        let next_piece = |mut file: &File| {
            let mut piece = Vec::new();
            file.by_ref().take(1 << 20).read_to_end(&mut piece).unwrap();
            piece
        };
        loop {
            let piece = next_piece(&running);
            assert!(piece == next_piece(&copy), "the copy is another program");
            if piece.is_empty() {
                break;
            }
        }
    }

    #[test]
    fn a_copy_is_used_again_until_it_is_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("factory");
        let image = dir.path().join("image");
        fs::write(&image, b"a small build").unwrap();
        let build = Build::of(b"a small build");
        let copy = || copy_of(dir.path(), &build, &exe, &image).unwrap();
        let path = copy().publish().unwrap().to_owned();
        assert_eq!(Build::of_file(&path).unwrap(), build);
        let inode = fs::metadata(&path).unwrap().ino();
        assert_eq!(
            fs::metadata(copy().publish().unwrap()).unwrap().ino(),
            inode
        );
        fs::write(&path, b"damaged").unwrap();
        assert_eq!(Build::of_file(copy().publish().unwrap()).unwrap(), build);
    }

    #[test]
    fn tidy_leaves_a_new_keepers_copy_and_an_executable_still_running_alone() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let store = crate::commands::open_a_store_of_a_test(
            &state.join("state.db"),
            uuid::Uuid::from_u128(1),
        );
        let os = os::Systemd::new().with_runtime_systemd_unit_dir(state);
        let service = state.join(crate::up::keeper_name(&store).unwrap().systemd_unit());
        let build = Build::of_file(Path::new("/bin/sleep")).unwrap();
        let folder = state.join("run").join(build.hex());
        fs::create_dir_all(&folder).unwrap();
        let old = folder.join("factory");
        os::write_program(&old, fs::read("/bin/sleep").unwrap()).unwrap();
        fs::write(&service, format!("ExecStart=\"{}\" keep\n", old.display())).unwrap();
        let exe = "/current/factory";
        assert!(!tidy(state, exe, &store, &os).unwrap());
        assert!(
            old.exists(),
            "only the keeper named by up may remove old copies"
        );
        fs::write(&service, format!("ExecStart=\"{exe}\" keep\n")).unwrap();
        let mut child = Command::new(&old).arg("30").spawn().unwrap();
        let more = tidy(state, exe, &store, &os).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(
            more && old.exists(),
            "keep the copy while a process runs it"
        );
        assert!(!tidy(state, exe, &store, &os).unwrap());
        assert!(!folder.exists(), "remove the copy once that process ends");
    }
}
