use std::fmt::Write;
use std::path::Path;

use anyhow::Context;

fn main() -> anyhow::Result<()> {
    println!("cargo::rerun-if-changed=changes");
    let files = change_notes::files_in(Path::new("changes"))?;
    let mut notes = String::from("&[\n");
    for note in change_notes::read(&files)? {
        writeln!(notes, "change_notes::{note:?},")?;
    }
    notes.push_str("]\n");
    let out = std::env::var_os("OUT_DIR").context("cargo sets OUT_DIR for a build script")?;
    std::fs::write(Path::new(&out).join("change_notes.rs"), notes)?;
    Ok(())
}
