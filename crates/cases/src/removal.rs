use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const OWNER_MAY_CHANGE: u32 = 0o700;

pub(crate) fn remove(tree: &Path) -> std::io::Result<()> {
    if std::fs::remove_dir_all(tree).is_ok() {
        return Ok(());
    }
    let mut closed = vec![tree.to_path_buf()];
    while let Some(directory) = closed.pop() {
        std::fs::set_permissions(
            &directory,
            std::fs::Permissions::from_mode(OWNER_MAY_CHANGE),
        )?;
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                closed.push(entry.path());
            }
        }
    }
    std::fs::remove_dir_all(tree)
}
