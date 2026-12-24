use std::io::{Error, Result};
use std::path::PathBuf;
use std::process::Command;

const CLOCK: &str = "drivers/clock.rs";

fn given(name: &str) -> Result<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .ok_or_else(|| Error::other(format!("cargo gives a build script {name}")))
}

fn main() -> Result<()> {
    println!("cargo::rerun-if-changed={CLOCK}");
    println!("cargo::rerun-if-env-changed=RUSTC_LINKER");
    let mut rustc = Command::new(given("RUSTC")?);
    if let Some(linker) = std::env::var_os("RUSTC_LINKER") {
        let mut option = std::ffi::OsString::from("linker=");
        option.push(linker);
        rustc.arg("-C").arg(option);
    }
    let compiled = rustc
        .args(["--edition", "2024", "--crate-type", "cdylib"])
        .args(["-C", "opt-level=2", "-C", "strip=symbols", "--target"])
        .arg(given("TARGET")?)
        .arg("-o")
        .arg(given("OUT_DIR")?.join("clock"))
        .arg(CLOCK)
        .output()?;
    let said = String::from_utf8_lossy(&compiled.stderr);
    if !compiled.status.success() {
        return Err(Error::other(format!(
            "rustc could not compile the clock of a later run: {said}"
        )));
    }
    for line in said.lines() {
        println!("cargo::warning={line}");
    }
    Ok(())
}
