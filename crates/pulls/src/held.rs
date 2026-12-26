use std::fs::File;
use std::path::Path;

use anyhow::Context;

pub fn held(state_dir: &Path, lock_file: &str) -> anyhow::Result<File> {
    let path = state_dir.join(lock_file);
    let held = std::fs::create_dir_all(state_dir).and_then(|()| {
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)?;
        file.lock()?;
        Ok(file)
    });
    held.with_context(|| format!("cannot lock {}", path.display()))
}
