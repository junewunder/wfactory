use std::fs::{File, Metadata};
use std::io::{Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use tempfile::NamedTempFile;

use crate::build::{Build, BuildUnread};

pub const DOCTOR_STATE_DIR: &str = "WF_DOCTOR_STATE_DIR";

const KEPT_IN: &str = "wf/builds";
const KEPT_AT_MOST: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeptDigests {
    dir: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ExactFile {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

#[derive(Debug, thiserror::Error)]
enum NotKept {
    #[error("doctor leaves the build cache as it found it")]
    ReadOnly,
    #[error("neither XDG_CACHE_HOME nor HOME names a folder to keep it in")]
    NoFolder,
    #[error("cannot write it in {}: {why}", dir.display())]
    Unwritable { dir: PathBuf, why: std::io::Error },
    #[error("the file changed while it was read")]
    ChangedMeanwhile,
    #[error(
        "the file changed in the second it was read, so a later change could leave the same change time"
    )]
    ChangedThisSecond,
}

impl KeptDigests {
    pub fn of_this_user() -> KeptDigests {
        let absolute = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
        };
        KeptDigests {
            dir: absolute("XDG_CACHE_HOME")
                .or_else(|| absolute("HOME").map(|home| home.join(".cache")))
                .map(|cache| cache.join(KEPT_IN)),
        }
    }

    #[cfg(test)]
    pub fn nowhere() -> KeptDigests {
        KeptDigests { dir: None }
    }

    pub fn build_of(&self, path: &Path) -> Result<Build, BuildUnread> {
        let unread = |error: std::io::Error| BuildUnread {
            path: path.to_path_buf(),
            why: error.to_string(),
        };
        self.build_of_open(path, &File::open(path).map_err(unread)?)
    }

    pub fn build_of_open(&self, path: &Path, mut file: &File) -> Result<Build, BuildUnread> {
        let unread = |error: std::io::Error| BuildUnread {
            path: path.to_path_buf(),
            why: error.to_string(),
        };
        let exact = ExactFile::of(&file.metadata().map_err(unread)?);
        if let Some(build) = self.kept(&exact) {
            return Ok(build);
        }
        let begun = self.begin();
        file.rewind().map_err(unread)?;
        let build = Build::read_whole(&mut file).map_err(unread)?;
        let after = ExactFile::of(&file.metadata().map_err(unread)?);
        let not_kept = begun
            .and_then(|begun| self.keep(begun, &exact, &after, &build))
            .err()
            .map(|why| why.to_string());
        tracing::debug!(
            name: "build.hashed",
            path = %path.display(),
            bytes = after.size,
            build = build.hex(),
            not_kept,
            "build.hashed"
        );
        Ok(build)
    }

    fn kept(&self, exact: &ExactFile) -> Option<Build> {
        let text = std::fs::read_to_string(self.dir.as_ref()?.join(exact.name())).ok()?;
        let (line, seal) = text.strip_suffix('\n')?.split_once('\n')?;
        if Build::of(line.as_bytes()).hex() != seal {
            return None;
        }
        let hex = line.strip_prefix(&exact.words())?.strip_prefix(' ')?;
        Build::parse(hex)
    }

    fn begin(&self) -> Result<NamedTempFile, NotKept> {
        if std::env::var_os(DOCTOR_STATE_DIR).is_some() {
            return Err(NotKept::ReadOnly);
        }
        let dir = self.dir.as_ref().ok_or(NotKept::NoFolder)?;
        std::fs::create_dir_all(dir)
            .and_then(|()| NamedTempFile::new_in(dir))
            .map_err(|why| self.unwritable(why))
    }

    fn keep(
        &self,
        mut begun: NamedTempFile,
        before: &ExactFile,
        after: &ExactFile,
        build: &Build,
    ) -> Result<(), NotKept> {
        if before != after {
            return Err(NotKept::ChangedMeanwhile);
        }
        let begun_at = begun
            .as_file()
            .metadata()
            .map_err(|why| self.unwritable(why))?
            .mtime();
        if begun_at <= before.changed.0 {
            return Err(NotKept::ChangedThisSecond);
        }
        let line = format!("{} {}", before.words(), build.hex());
        let seal = Build::of(line.as_bytes());
        writeln!(begun, "{line}\n{}", seal.hex()).map_err(|why| self.unwritable(why))?;
        let dir = self.dir.as_ref().ok_or(NotKept::NoFolder)?;
        begun
            .persist(dir.join(before.name()))
            .map_err(|refused| self.unwritable(refused.error))?;
        remove_all_but_the_newest(dir, KEPT_AT_MOST).map_err(|why| self.unwritable(why))
    }

    fn unwritable(&self, why: std::io::Error) -> NotKept {
        NotKept::Unwritable {
            dir: self.dir.clone().unwrap_or_default(),
            why,
        }
    }
}

impl ExactFile {
    fn of(file: &Metadata) -> ExactFile {
        ExactFile {
            device: file.dev(),
            inode: file.ino(),
            size: file.size(),
            modified: (file.mtime(), file.mtime_nsec()),
            changed: (file.ctime(), file.ctime_nsec()),
        }
    }

    fn name(&self) -> String {
        format!("{:x}-{:x}", self.device, self.inode)
    }

    fn words(&self) -> String {
        format!(
            "device {} inode {} size {} modified {}.{:09} changed {}.{:09} sha256",
            self.device,
            self.inode,
            self.size,
            self.modified.0,
            self.modified.1,
            self.changed.0,
            self.changed.1
        )
    }
}

fn remove_all_but_the_newest(dir: &Path, at_most: usize) -> std::io::Result<()> {
    let mut found: Vec<_> = std::fs::read_dir(dir)?
        .flatten()
        .filter_map(|entry| {
            let written = entry.metadata().and_then(|file| file.modified()).ok()?;
            Some((written, entry.path()))
        })
        .collect();
    found.sort();
    let extra = found.len().saturating_sub(at_most);
    for (_, path) in found.into_iter().take(extra) {
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::{File, FileTimes};
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use tempfile::TempDir;

    use super::{ExactFile, KeptDigests, remove_all_but_the_newest};
    use crate::Build;

    struct World {
        root: TempDir,
        kept: KeptDigests,
    }

    impl World {
        fn new() -> World {
            let root = tempfile::tempdir().unwrap();
            let kept = KeptDigests {
                dir: Some(root.path().join("cache/wf/builds")),
            };
            World { root, kept }
        }

        fn image(&self, content: &str) -> PathBuf {
            let path = self.root.path().join("image");
            std::fs::write(&path, content).unwrap();
            self.wait_until_its_change_is_a_second_old(&path);
            path
        }

        fn wait_until_its_change_is_a_second_old(&self, path: &Path) {
            let changed = std::fs::metadata(path).unwrap().ctime();
            let probe = self.root.path().join("probe");
            loop {
                std::fs::write(&probe, "now").unwrap();
                if std::fs::metadata(&probe).unwrap().mtime() > changed {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        fn kept_of(&self, path: &Path) -> Option<Build> {
            self.kept.kept(&exact(path))
        }

        fn entry(&self, path: &Path) -> PathBuf {
            self.kept.dir.as_ref().unwrap().join(exact(path).name())
        }
    }

    fn exact(path: &Path) -> ExactFile {
        ExactFile::of(&std::fs::metadata(path).unwrap())
    }

    #[test]
    fn a_file_is_kept_under_its_own_digest_and_found_again() {
        let world = World::new();
        let image = world.image("one");
        assert_eq!(world.kept_of(&image), None);
        assert_eq!(world.kept.build_of(&image).unwrap(), Build::of(b"one"));
        assert_eq!(world.kept_of(&image), Some(Build::of(b"one")));
        assert_eq!(world.kept.build_of(&image).unwrap(), Build::of(b"one"));
    }

    #[test]
    fn content_replaced_at_the_same_length_with_the_modification_time_put_back_gets_its_own_digest()
    {
        let world = World::new();
        let image = world.image("one");
        let before = std::fs::metadata(&image).unwrap();
        world.kept.build_of(&image).unwrap();
        let put_back = |path: &Path| {
            File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(FileTimes::new().set_modified(before.modified().unwrap()))
                .unwrap();
            let after = std::fs::metadata(path).unwrap();
            assert_eq!(
                (after.len(), after.modified().unwrap()),
                (before.len(), before.modified().unwrap())
            );
        };

        std::fs::write(&image, "two").unwrap();
        put_back(&image);
        assert_eq!(std::fs::metadata(&image).unwrap().ino(), before.ino());
        assert_eq!(world.kept.build_of(&image).unwrap(), Build::of(b"two"));

        let other = world.root.path().join("other");
        std::fs::write(&other, "six").unwrap();
        put_back(&other);
        std::fs::rename(&other, &image).unwrap();
        assert_eq!(world.kept.build_of(&image).unwrap(), Build::of(b"six"));
    }

    #[test]
    fn a_file_changed_in_the_second_it_is_read_is_not_kept() {
        let world = World::new();
        let image = world.root.path().join("image");
        std::fs::write(&image, "one").unwrap();
        assert_eq!(world.kept.build_of(&image).unwrap(), Build::of(b"one"));
        if let Ok(entry) = std::fs::metadata(world.entry(&image)) {
            assert!(entry.mtime() > std::fs::metadata(&image).unwrap().ctime());
        }
    }

    #[test]
    fn a_missing_or_damaged_digest_is_worked_out_again_and_kept_again() {
        let world = World::new();
        let image = world.image("one");
        let right = Build::of(b"one");
        world.kept.build_of(&image).unwrap();
        let entry = world.entry(&image);
        let whole = std::fs::read(&entry).unwrap();
        let text = String::from_utf8(whole.clone()).unwrap();
        let another = text.replacen(right.hex(), Build::of(b"two").hex(), 1);
        assert_ne!(another, text);
        for damaged in [
            Vec::new(),
            vec![0; whole.len()],
            vec![0xff; 9],
            whole[..whole.len() / 2].to_vec(),
            another.into_bytes(),
        ] {
            std::fs::write(&entry, &damaged).unwrap();
            assert_eq!(world.kept_of(&image), None, "{damaged:?}");
            assert_eq!(world.kept.build_of(&image).unwrap(), right);
            assert_eq!(world.kept_of(&image), Some(right.clone()));
        }
        std::fs::remove_file(&entry).unwrap();
        assert_eq!(world.kept.build_of(&image).unwrap(), right);
        assert_eq!(world.kept_of(&image), Some(right));
    }

    #[test]
    fn a_digest_that_cannot_be_kept_is_still_worked_out() {
        let world = World::new();
        let image = world.image("one");
        let nowhere = KeptDigests::nowhere();
        let under_a_file = KeptDigests {
            dir: Some(image.join("builds")),
        };
        for kept in [nowhere, under_a_file] {
            assert_eq!(kept.build_of(&image).unwrap(), Build::of(b"one"));
        }
        std::fs::create_dir_all(world.entry(&image)).unwrap();
        assert_eq!(world.kept.build_of(&image).unwrap(), Build::of(b"one"));
    }

    #[test]
    fn reading_a_file_whole_to_verify_it_ignores_what_is_kept() {
        let world = World::new();
        let image = world.image("one");
        world.kept.build_of(&image).unwrap();
        let line = format!("{} {}", exact(&image).words(), Build::of(b"two").hex());
        let sealed = format!("{line}\n{}\n", Build::of(line.as_bytes()).hex());
        std::fs::write(world.entry(&image), sealed).unwrap();
        assert_eq!(world.kept.build_of(&image).unwrap(), Build::of(b"two"));
        assert_eq!(Build::of_file(&image).unwrap(), Build::of(b"one"));
    }

    #[test]
    fn only_the_newest_digests_stay() {
        let dir = tempfile::tempdir().unwrap();
        let now = std::fs::metadata(dir.path()).unwrap().modified().unwrap();
        for (name, age) in [("old", 30), ("older", 40), ("new", 10), ("newer", 5)] {
            File::create(dir.path().join(name))
                .unwrap()
                .set_modified(now - Duration::from_secs(age))
                .unwrap();
        }
        remove_all_but_the_newest(dir.path(), 2).unwrap();
        let mut left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["new", "newer"]);
    }
}
