use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{JobSpec, Os, PATH, StartError, program_in_dir};

pub const NOT_EXECUTED_EXIT: i32 = 203;
pub const NO_EXECUTABLE_FOUND: &str = "Failed to find executable";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FoundProgram {
    Runnable,
    NotExecutable(PathBuf),
    Nowhere,
}

pub fn find_program(program: &Path, path: Option<&str>) -> FoundProgram {
    let candidates: Vec<PathBuf> = if program.as_os_str().as_encoded_bytes().contains(&b'/') {
        vec![program.to_owned()]
    } else {
        path.unwrap_or_default()
            .split(':')
            .filter(|dir| !dir.is_empty())
            .map(|dir| Path::new(dir).join(program))
            .collect()
    };
    let mut not_executable = None;
    for candidate in candidates {
        let Ok(metadata) = std::fs::metadata(&candidate) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        if metadata.permissions().mode() & 0o111 != 0 {
            return FoundProgram::Runnable;
        }
        not_executable.get_or_insert(candidate);
    }
    not_executable.map_or(FoundProgram::Nowhere, FoundProgram::NotExecutable)
}

pub fn find_program_from(dir: &Path, program: &str, path: Option<&str>) -> FoundProgram {
    let launched = program_in_dir(&OsString::from(program), dir);
    find_program(Path::new(&launched), path)
}

pub fn missing_program(os: &dyn Os, spec: &JobSpec, error: &StartError) -> Option<String> {
    let StartError::Refused { message, .. } = error else {
        return None;
    };
    let launched = PathBuf::from(spec.command_in_dir().into_iter().next()?);
    let path = os
        .path_for_a_job(&spec.env)
        .path
        .or_else(|| std::env::var(PATH).ok());
    let gone = message.contains(&format!("{NO_EXECUTABLE_FOUND} {}", launched.display()))
        || find_program(&launched, path.as_deref()) != FoundProgram::Runnable;
    gone.then(|| spec.command.first().cloned()).flatten()
}

pub fn write_program(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    write_program_with_mode(path, contents, 0o755)
}

pub fn write_program_with_mode(
    path: impl AsRef<Path>,
    contents: impl AsRef<[u8]>,
    mode: u32,
) -> std::io::Result<()> {
    let path = path.as_ref();
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|error| {
            std::io::Error::new(
                error.kind(),
                format!(
                    "cannot make the folder of the program {}: {error}",
                    path.display()
                ),
            )
        })?;
    }
    let source = tempfile::Builder::new()
        .prefix("wf-program-")
        .tempfile()?
        .into_temp_path();
    std::fs::write(&source, contents)?;
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(std::io::Error::new(
                error.kind(),
                format!("cannot replace the program {}: {error}", path.display()),
            ));
        }
        _ => {}
    }
    let copied = Command::new("cp")
        .arg("--")
        .arg(&*source)
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            std::io::Error::new(
                error.kind(),
                format!("cannot run cp to write {}: {error}", path.display()),
            )
        })?;
    if !copied.status.success() {
        return Err(std::io::Error::other(format!(
            "cp could not write the program {}: {}",
            path.display(),
            String::from_utf8_lossy(&copied.stderr).trim()
        )));
    }
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    source.close()
}
