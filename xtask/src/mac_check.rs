use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::bail;

use crate::quick_pass::said_by;

const TARGET: &str = "aarch64-apple-darwin";
const STAND_INS: &str = "xtask/mac-stand-ins";

pub fn run(root: &Path) -> anyhow::Result<()> {
    if !has_the_standard_library(root)? {
        bail!(
            "the standard library for {TARGET} is not installed: run rustup target add {TARGET}, then cargo xtask mac-check again"
        );
    }
    let mut check = crate::cargo(
        root,
        &["check", "--workspace", "--all-targets", "--target", TARGET],
    );
    if !cfg!(target_vendor = "apple") {
        check.envs(stand_ins_for_what_only_a_mac_has(root));
    }
    if !crate::start(&mut check, crate::CARGO_REMEDY)?
        .wait()?
        .success()
    {
        bail!("the workspace does not compile for {TARGET}, as shown above");
    }
    println!("xtask mac-check: every crate, example and test compiles for {TARGET}");
    Ok(())
}

fn has_the_standard_library(root: &Path) -> anyhow::Result<bool> {
    let mut asked = Command::new(rustc());
    asked.args(["--print", "target-libdir", "--target", TARGET]);
    let folder = said_by(root, &mut asked)?;
    Ok(Path::new(folder.trim_end()).is_dir())
}

pub fn compiler_that_says_it_runs_on_a_mac() -> anyhow::Result<[(&'static str, OsString); 4]> {
    let stand_in = crate::workspace_root()?.join(STAND_INS).join("rustc");
    Ok([
        ("RUSTC", stand_in.into_os_string()),
        ("RUSTC_BEHIND_THE_STAND_IN", rustc()),
        ("MAC_TARGET", TARGET.into()),
        ("CARGO_CACHE_RUSTC_INFO", "0".into()),
    ])
}

fn rustc() -> OsString {
    std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into())
}

fn stand_ins_for_what_only_a_mac_has(root: &Path) -> [(&'static str, PathBuf); 4] {
    let folder = root.join(STAND_INS);
    let compiler = folder.join("compiler");
    [
        ("CC_aarch64_apple_darwin", compiler.clone()),
        ("CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER", compiler),
        ("AR_aarch64_apple_darwin", folder.join("archiver")),
        ("SDKROOT", folder),
    ]
}
