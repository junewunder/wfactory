use std::io::{Error, Result};
use std::path::PathBuf;
use std::process::Command;

const PROGRAM: &str = "program";

fn given(name: &str) -> Result<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .ok_or_else(|| Error::other(format!("cargo gives a build script {name}")))
}

fn main() -> Result<()> {
    println!("cargo::rerun-if-changed={PROGRAM}");
    let out = given("OUT_DIR")?;
    let made = out.join("gh.new");
    let mut rustc = Command::new(given("RUSTC")?);
    if let Some(linker) = std::env::var_os("RUSTC_LINKER") {
        let mut option = std::ffi::OsString::from("linker=");
        option.push(linker);
        rustc.arg("-C").arg(option);
    }
    let compiled = rustc
        .args(["--edition", "2024", "-C", "strip=debuginfo", "--target"])
        .arg(given("TARGET")?)
        .arg("-o")
        .arg(&made)
        .arg(PathBuf::from(PROGRAM).join("main.rs"))
        .output()?;
    let said = String::from_utf8_lossy(&compiled.stderr);
    if !compiled.status.success() {
        return Err(Error::other(format!(
            "rustc could not compile the fake GitHub: {said}"
        )));
    }
    for line in said.lines() {
        println!("cargo::warning={line}");
    }
    std::fs::rename(made, out.join("gh"))
}
