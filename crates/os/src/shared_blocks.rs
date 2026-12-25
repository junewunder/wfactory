use std::path::Path;

pub fn copy_sharing_blocks(from: &Path, to: &Path) -> std::io::Result<()> {
    let source = std::fs::File::open(from)?;
    let found = source.metadata()?;
    let made = clone_of(&source, to)?;
    made.set_permissions(found.permissions())?;
    made.set_modified(found.modified()?)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn clone_of(source: &std::fs::File, to: &Path) -> std::io::Result<std::fs::File> {
    let made = std::fs::File::create_new(to)?;
    if let Err(refused) = rustix::fs::ioctl_ficlone(&made, source) {
        drop(made);
        std::fs::remove_file(to)?;
        return Err(refused.into());
    }
    Ok(made)
}

#[cfg(target_vendor = "apple")]
fn clone_of(source: &std::fs::File, to: &Path) -> std::io::Result<std::fs::File> {
    let flags = rustix::fs::CloneFlags::empty();
    rustix::fs::fclonefileat(source, rustix::fs::CWD, to, flags)?;
    std::fs::File::open(to)
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn clone_of(_: &std::fs::File, _: &Path) -> std::io::Result<std::fs::File> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, SystemTime};

    use super::copy_sharing_blocks;

    #[test]
    fn a_copy_is_the_same_file_apart_from_the_blocks_it_shares_or_is_not_there() {
        let beside_the_build = crate::executable().unwrap();
        let dir = tempfile::tempdir_in(beside_the_build.parent().unwrap()).unwrap();
        let [from, to] = ["from", "to"].map(|name| dir.path().join(name));
        std::fs::write(&from, "text").unwrap();
        std::fs::set_permissions(&from, PermissionsExt::from_mode(0o640)).unwrap();
        let written = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let source = std::fs::File::options().write(true).open(&from).unwrap();
        source.set_modified(written).unwrap();
        match copy_sharing_blocks(&from, &to) {
            Err(_) => assert!(!to.exists(), "a refused copy leaves nothing"),
            Ok(()) => {
                let (from, made) = (from.metadata().unwrap(), to.metadata().unwrap());
                assert_eq!(made.modified().unwrap(), from.modified().unwrap());
                assert_eq!(made.permissions(), from.permissions());
                assert_eq!(std::fs::read_to_string(&to).unwrap(), "text");
                std::fs::write(&to, "other").unwrap();
                assert_eq!(std::fs::read(dir.path().join("from")).unwrap(), b"text");
            }
        }
    }
}
