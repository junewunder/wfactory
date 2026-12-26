use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::build::{Build, BuildUnread, RUNNING_IMAGE};
use crate::kept_digests::KeptDigests;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot find this executable's path: {why}")]
pub struct ExecutableUnknown {
    pub why: String,
}

#[derive(Debug)]
pub(crate) struct AtStart {
    path: Result<PathBuf, ExecutableUnknown>,
    image: Image,
}

#[derive(Debug)]
enum Image {
    AlwaysAt(PathBuf),
    KeptOpen(Result<(PathBuf, File), BuildUnread>),
}

static AT_START: OnceLock<AtStart> = OnceLock::new();

pub fn read_executable_at_start() {
    AtStart::of_this_process();
}

pub fn executable() -> Result<PathBuf, ExecutableUnknown> {
    AtStart::of_this_process().path.clone()
}

impl AtStart {
    pub(crate) fn of_this_process() -> &'static AtStart {
        AT_START.get_or_init(|| AtStart::read(read_executable(), Path::new(RUNNING_IMAGE)))
    }

    fn read(path: Result<PathBuf, ExecutableUnknown>, running_image: &Path) -> AtStart {
        let image = if running_image.exists() {
            Image::AlwaysAt(running_image.to_path_buf())
        } else {
            Image::KeptOpen(open(&path, running_image))
        };
        AtStart { path, image }
    }

    pub(crate) fn build(&self, kept: &KeptDigests) -> Result<Build, BuildUnread> {
        match &self.image {
            Image::AlwaysAt(path) => kept.build_of(path),
            Image::KeptOpen(Ok((path, file))) => kept.build_of_open(path, file),
            Image::KeptOpen(Err(unread)) => Err(unread.clone()),
        }
    }
}

fn open(
    path: &Result<PathBuf, ExecutableUnknown>,
    running_image: &Path,
) -> Result<(PathBuf, File), BuildUnread> {
    let path = path.as_ref().map_err(|error| BuildUnread {
        path: running_image.to_path_buf(),
        why: format!("there is no {} here, and {error}", running_image.display()),
    })?;
    let file = File::open(path).map_err(|error| BuildUnread {
        path: path.clone(),
        why: error.to_string(),
    })?;
    Ok((path.clone(), file))
}

#[expect(
    clippy::disallowed_methods,
    reason = "the one place the executable's path is read, once per process, before an install can replace the file and leave the path ending in (deleted)"
)]
fn read_executable() -> Result<PathBuf, ExecutableUnknown> {
    std::env::current_exe().map_err(|error| ExecutableUnknown {
        why: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read};
    use std::path::Path;
    use std::process::{Command, Stdio};

    use super::{AtStart, executable, read_executable, read_executable_at_start};
    use crate::Build;
    use crate::kept_digests::KeptDigests;

    const NAMES_ITS_BUILD: &str = "WF_TEST_NAMES_ITS_BUILD_WHEN_ASKED";
    const NO_RUNNING_IMAGE: &str = "/no/running/image/here";
    const STARTED: &str = "the program has started";
    const IS_BUILD: &str = "the program is build ";

    #[test]
    fn the_executables_path_is_read_once_and_names_the_running_file() {
        read_executable_at_start();
        let path = executable().unwrap();
        assert_eq!(executable().unwrap(), path);
        assert!(path.is_file(), "{}", path.display());
        assert!(!path.to_string_lossy().ends_with(" (deleted)"));
    }

    #[test]
    fn a_process_made_only_to_name_its_build_for_the_tests_that_replace_its_program() {
        if std::env::var_os(NAMES_ITS_BUILD).is_none() {
            return;
        }
        let at_start = AtStart::read(read_executable(), Path::new(NO_RUNNING_IMAGE));
        println!("\n{STARTED}");
        std::io::stdin().read_to_end(&mut Vec::new()).unwrap();
        let build = at_start.build(&KeptDigests::of_this_user()).unwrap();
        println!("\n{IS_BUILD}{}", build.hex());
    }

    fn started_build_and_the_one_named_after(change: impl FnOnce(&Path)) -> (Build, String) {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("program");
        let copied = Command::new("cp")
            .arg(executable().unwrap())
            .arg(&program)
            .status()
            .unwrap();
        assert!(copied.success());
        let started = Build::of_file(&program).unwrap();
        let mut process = Command::new(&program)
            .args([
                "--exact",
                "executable::tests::a_process_made_only_to_name_its_build_for_the_tests_that_replace_its_program",
                "--nocapture",
            ])
            .env(NAMES_ITS_BUILD, "1")
            .env("XDG_CACHE_HOME", dir.path().join("cache"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(process.stdout.take().unwrap())
            .lines()
            .map(Result::unwrap);
        assert!(lines.any(|line| line == STARTED));
        change(&program);
        drop(process.stdin.take());
        let named = lines.find_map(|line| line.strip_prefix(IS_BUILD).map(str::to_owned));
        assert!(process.wait().unwrap().success());
        (started, named.unwrap())
    }

    #[test]
    fn a_program_replaced_after_its_start_names_the_build_it_runs() {
        let (started, named) = started_build_and_the_one_named_after(|program| {
            let next = program.with_file_name("next");
            std::fs::write(&next, "another build").unwrap();
            std::fs::rename(&next, program).unwrap();
            assert_eq!(
                Build::of_file(program).unwrap(),
                Build::of(b"another build")
            );
        });
        assert_eq!(named, started.hex());
    }

    #[test]
    fn a_program_deleted_after_its_start_names_the_build_it_runs() {
        let (started, named) = started_build_and_the_one_named_after(|program| {
            std::fs::remove_file(program).unwrap();
        });
        assert_eq!(named, started.hex());
    }

    #[test]
    fn a_program_that_cannot_be_opened_at_its_start_fails_only_who_asks_for_its_build() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("program");
        let at_start = AtStart::read(Ok(program.clone()), Path::new(NO_RUNNING_IMAGE));
        std::fs::write(&program, "written after the start").unwrap();
        assert_eq!(at_start.path.as_ref(), Ok(&program));
        let unread = at_start.build(&KeptDigests::of_this_user()).unwrap_err();
        assert_eq!(unread.path, program);
        assert!(
            unread.to_string().contains(&program.display().to_string()),
            "{unread}"
        );
    }

    #[test]
    fn a_build_asked_for_twice_is_read_from_the_start_of_the_open_file_each_time() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("program");
        std::fs::write(&program, "one").unwrap();
        let at_start = AtStart::read(Ok(program), Path::new(NO_RUNNING_IMAGE));
        let nowhere = KeptDigests::nowhere();
        for _ in 0..2 {
            assert_eq!(at_start.build(&nowhere).unwrap(), Build::of(b"one"));
        }
    }
}
