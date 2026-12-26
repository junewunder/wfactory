use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

pub const PATH: &str = "PATH";
pub(crate) const TMPDIR: &str = "TMPDIR";
pub const FROM_THE_CALLER: [&str; 6] = ["HOME", "USER", "LOGNAME", "SHELL", "LANG", TMPDIR];
pub const OPEN_FILES: u64 = 10240;

const HOME: &str = "HOME";
const PATH_WHEN_NONE_IS_GIVEN: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
const TOOLS_IN_A_HOME: &str = ".cargo/bin";
const TOOLS_OF_A_MAC: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];
const TEMPORARY_ROOT: &str = "/var/tmp";
const TEMPORARY_PREFIX: &str = "wf-job-";
const RANDOM_CHARACTERS: usize = 16;

pub fn new_job_tmpdir() -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(TEMPORARY_PREFIX)
        .rand_bytes(RANDOM_CHARACTERS)
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(TEMPORARY_ROOT)
}

fn is_job_tmpdir_name(name: &str) -> bool {
    name.strip_prefix(TEMPORARY_PREFIX).is_some_and(|suffix| {
        suffix.len() == RANDOM_CHARACTERS && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

pub fn job_tmpdir_path(name: &str) -> Option<PathBuf> {
    is_job_tmpdir_name(name).then(|| Path::new(TEMPORARY_ROOT).join(name))
}

fn in_job_tmpdir(path: &Path) -> bool {
    path.strip_prefix(TEMPORARY_ROOT)
        .or_else(|_| path.strip_prefix("/private/var/tmp"))
        .ok()
        .and_then(|relative| relative.iter().next()?.to_str())
        .is_some_and(is_job_tmpdir_name)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobPath {
    pub path: Option<String>,
    pub added: Vec<PathBuf>,
}

impl JobPath {
    pub fn as_given(env: &BTreeMap<String, String>) -> JobPath {
        JobPath {
            path: env.get(PATH).cloned(),
            added: Vec::new(),
        }
    }

    pub(crate) fn or_the_usual(env: &BTreeMap<String, String>) -> JobPath {
        JobPath {
            path: Some(
                env.get(PATH)
                    .map_or(PATH_WHEN_NONE_IS_GIVEN, String::as_str)
                    .to_owned(),
            ),
            added: Vec::new(),
        }
    }

    pub(crate) fn with_the_tools_of_a_mac(self, home: Option<&str>) -> JobPath {
        let of_the_home = home.map(|home| Path::new(home).join(TOOLS_IN_A_HOME));
        let there = of_the_home
            .into_iter()
            .chain(TOOLS_OF_A_MAC.map(PathBuf::from))
            .filter(|folder| folder.is_dir());
        self.ending_in(there)
    }

    pub fn ending_in(mut self, folders: impl IntoIterator<Item = PathBuf>) -> JobPath {
        for folder in folders {
            let Some(name) = folder.to_str().filter(|name| !name.contains(':')) else {
                continue;
            };
            let path = self.path.unwrap_or_default();
            let is_in_it = std::env::split_paths(&path).any(|given| given == folder);
            if is_in_it || !folder.is_absolute() {
                self.path = Some(path);
                continue;
            }
            self.path = Some(if path.is_empty() {
                name.to_owned()
            } else {
                format!("{path}:{name}")
            });
            self.added.push(folder);
        }
        self
    }
}

pub(crate) fn from_the_caller(caller: impl Fn(&str) -> Option<String>) -> BTreeMap<String, String> {
    let passed = FROM_THE_CALLER
        .into_iter()
        .filter_map(|name| Some((name.to_owned(), caller(name)?)))
        .filter(|(name, value)| name != TMPDIR || !in_job_tmpdir(Path::new(value)));
    passed
        .chain([(PATH.to_owned(), PATH_WHEN_NONE_IS_GIVEN.to_owned())])
        .collect()
}

pub(crate) fn home_in(env: &BTreeMap<String, String>) -> Option<String> {
    env.get(HOME).cloned().or_else(|| std::env::var(HOME).ok())
}

fn raised(limit: &Rlimit) -> Option<Rlimit> {
    let wanted = limit
        .maximum
        .map_or(OPEN_FILES, |hard| hard.min(OPEN_FILES));
    let is_lower = limit.current.is_some_and(|soft| soft < wanted);
    is_lower.then_some(Rlimit {
        current: Some(wanted),
        maximum: limit.maximum,
    })
}

pub(crate) fn raise_open_files() -> std::io::Result<()> {
    match raised(&getrlimit(Resource::Nofile)) {
        Some(raised) => Ok(setrlimit(Resource::Nofile, raised)?),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use rustix::process::Rlimit;

    use super::{JobPath, from_the_caller, raised};

    fn path(given: &str) -> JobPath {
        JobPath::as_given(&BTreeMap::from([(String::from("PATH"), given.to_owned())]))
    }

    #[test]
    fn a_folder_is_added_once_at_the_end_and_never_when_the_path_has_it() {
        let folders = || ["/tools", "/more"].map(PathBuf::from);
        for (given, whole, added) in [
            (
                "/usr/bin:/bin",
                "/usr/bin:/bin:/tools:/more",
                &folders()[..],
            ),
            ("/tools/:/bin", "/tools/:/bin:/more", &folders()[1..]),
            ("/more:/tools", "/more:/tools", &[]),
            ("", "/tools:/more", &folders()),
        ] {
            let path = path(given).ending_in(folders());
            assert_eq!(path.path.as_deref(), Some(whole));
            assert_eq!(path.added, added, "{given}");
        }
    }

    #[test]
    fn a_folder_a_path_cannot_name_is_left_out() {
        for folder in ["/a:b/.cargo/bin", "relative/.cargo/bin"] {
            let path = path("/bin").ending_in([PathBuf::from(folder)]);
            assert_eq!(path.path.as_deref(), Some("/bin"), "{folder}");
            assert!(path.added.is_empty());
        }
    }

    #[test]
    fn only_the_six_variables_of_the_caller_are_passed_and_its_path_is_not() {
        let env = from_the_caller(|name| Some(format!("made-up {name}")));
        let names: Vec<&str> = env.keys().map(String::as_str).collect();
        assert_eq!(
            names,
            ["HOME", "LANG", "LOGNAME", "PATH", "SHELL", "TMPDIR", "USER"]
        );
        assert!(!env["PATH"].contains("made-up"));
    }

    #[test]
    fn only_temporary_folders_of_jobs_are_left_out_of_the_callers_environment() {
        for (dir, passed) in [
            ("/var/tmp/wf-job-0123456789abcdef", false),
            ("/private/var/tmp/wf-job-0123456789abcdef/build", false),
            ("/var/tmp/wf-job-logs", true),
            ("/other/wf-job-0123456789abcdef", true),
        ] {
            let env = from_the_caller(|name| (name == "TMPDIR").then(|| dir.to_owned()));
            assert_eq!(env.contains_key("TMPDIR"), passed, "{dir}");
        }
    }

    #[test]
    fn the_open_files_are_raised_to_10240_or_the_hard_limit_and_never_lowered() {
        for (soft, hard, wanted) in [
            (Some(256), None, Some(10240)),
            (Some(256), Some(524_288), Some(10240)),
            (Some(256), Some(4096), Some(4096)),
            (Some(4096), Some(4096), None),
            (Some(65_536), None, None),
            (None, None, None),
        ] {
            let limit = Rlimit {
                current: soft,
                maximum: hard,
            };
            let raised = raised(&limit);
            assert_eq!(raised.as_ref().and_then(|limit| limit.current), wanted);
            assert!(raised.is_none_or(|limit| limit.maximum == hard));
        }
    }
}
