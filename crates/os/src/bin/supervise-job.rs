use std::io::{Error, Result};
use std::path::Path;

fn main() -> Result<()> {
    let words: Vec<_> = std::env::args_os().skip(1).collect();
    let (detached, folder) = match words.as_slice() {
        [asked, folder] if asked == os::SUPERVISE_JOB => (false, folder),
        [asked, detached, folder] if asked == os::SUPERVISE_JOB && detached == os::DETACHED => {
            (true, folder)
        }
        _ => {
            return Err(Error::other(
                "this program only supervises a job that os::Supervised starts",
            ));
        }
    };
    os::supervise_job(Path::new(folder), detached)
}
