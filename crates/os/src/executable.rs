use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot find this executable's path: {why}")]
pub struct ExecutableUnknown {
    pub why: String,
}

static AT_START: OnceLock<Result<PathBuf, ExecutableUnknown>> = OnceLock::new();

pub fn read_executable_at_start() {
    AT_START.get_or_init(read_executable);
}

pub fn executable() -> Result<PathBuf, ExecutableUnknown> {
    AT_START.get_or_init(read_executable).clone()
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
    use super::{executable, read_executable_at_start};

    #[test]
    fn the_executables_path_is_read_once_and_names_the_running_file() {
        read_executable_at_start();
        let path = executable().unwrap();
        assert_eq!(executable().unwrap(), path);
        assert!(path.is_file(), "{}", path.display());
        assert!(!path.to_string_lossy().ends_with(" (deleted)"));
    }
}
