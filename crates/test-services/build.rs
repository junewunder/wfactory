use std::io::{Error, Result};
use std::path::PathBuf;
use std::process::Command;

const PROGRAMS: [(&str, &str); 2] = [("program", "stand-in"), ("counter", "counter")];

fn given(name: &str) -> Result<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .ok_or_else(|| Error::other(format!("cargo gives a build script {name}")))
}

fn main() -> Result<()> {
    for (sources, _) in PROGRAMS {
        println!("cargo::rerun-if-changed={sources}");
    }
    if given("CARGO_CFG_TARGET_OS")?.as_os_str() != "linux" {
        return Ok(());
    }
    for (sources, name) in PROGRAMS {
        compile(sources, name)?;
    }
    Ok(())
}

fn compile(sources: &str, name: &str) -> Result<()> {
    let out = given("OUT_DIR")?;
    let made = out.join(format!("{name}.new"));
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
        .arg(PathBuf::from(sources).join("main.rs"))
        .output()?;
    let said = String::from_utf8_lossy(&compiled.stderr);
    if !compiled.status.success() {
        return Err(Error::other(format!(
            "rustc could not compile {sources}/main.rs of test-services: {said}"
        )));
    }
    for line in said.lines() {
        println!("cargo::warning={line}");
    }
    std::fs::rename(made, out.join(name))
}
