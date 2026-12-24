use std::path::PathBuf;

const MODULE: &str = "src/stand_in.py";

fn main() -> std::io::Result<()> {
    println!("cargo::rerun-if-changed={MODULE}");
    let out = std::env::var_os("OUT_DIR").map(PathBuf::from);
    let out = out.ok_or_else(|| std::io::Error::other("cargo gives a build script OUT_DIR"))?;
    std::fs::copy(MODULE, out.join("stand_in.py")).map(|_| ())
}
