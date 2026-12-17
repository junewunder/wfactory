use std::path::Path;
use std::process::{Command, Stdio};

pub fn write_program(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    write_program_with_mode(path, contents, 0o755)
}

pub fn write_program_with_mode(
    path: impl AsRef<Path>,
    contents: impl AsRef<[u8]>,
    mode: u32,
) -> std::io::Result<()> {
    let path = path.as_ref();
    let source = tempfile::Builder::new()
        .prefix("wf-program-")
        .tempfile()?
        .into_temp_path();
    std::fs::write(&source, contents)?;
    let installed = Command::new("install")
        .arg("-D")
        .arg("-m")
        .arg(format!("{mode:o}"))
        .arg("--")
        .arg(&*source)
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            std::io::Error::new(
                error.kind(),
                format!("cannot run install to write {}: {error}", path.display()),
            )
        })?;
    if !installed.status.success() {
        return Err(std::io::Error::other(format!(
            "install could not write the program {}: {}",
            path.display(),
            String::from_utf8_lossy(&installed.stderr).trim()
        )));
    }
    source.close()
}
