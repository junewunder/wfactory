use std::fmt::{Debug, Write};
use std::path::Path;

use anyhow::Context;

fn main() -> anyhow::Result<()> {
    println!("cargo::rerun-if-changed=changes");
    println!("cargo::rerun-if-changed=calls");
    let changes = change_notes::files_in(Path::new("changes"))?;
    let changes = change_notes::read(&changes)?;
    write("change_notes.rs", "change_notes", &changes)?;
    let calls = change_notes::files_in(Path::new("calls"))?;
    let calls = change_notes::calls::read(&calls)?;
    write("call_notes.rs", "change_notes::calls", &calls)
}

fn write(file: &str, module: &str, notes: &[impl Debug]) -> anyhow::Result<()> {
    let mut text = String::from("&[\n");
    for note in notes {
        writeln!(text, "{module}::{note:?},")?;
    }
    text.push_str("]\n");
    let out = std::env::var_os("OUT_DIR").context("cargo sets OUT_DIR for a build script")?;
    std::fs::write(Path::new(&out).join(file), text)?;
    Ok(())
}
