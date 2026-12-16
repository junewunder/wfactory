use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disk {
    pub free: u64,
    pub total: u64,
}

impl Disk {
    pub fn read(dir: &Path) -> Result<Disk, String> {
        let stat = rustix::fs::statvfs(dir)
            .map_err(|error| format!("cannot read free space at {}: {error}", dir.display()))?;
        Ok(Disk {
            free: stat.f_bavail.saturating_mul(stat.f_frsize),
            total: stat.f_blocks.saturating_mul(stat.f_frsize),
        })
    }
}
