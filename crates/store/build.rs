use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("--git-dir=../../.git")
        .args(args)
        .env_remove("GIT_COMMON_DIR")
        .output()
        .ok()?;
    output.status.success().then_some(())?;
    Some(String::from_utf8(output.stdout).ok()?.trim().to_owned())
}

fn watch(name: &str) {
    if let Some(path) = git(&["rev-parse", "--git-path", name]) {
        println!("cargo::rerun-if-changed={path}");
    }
}

fn main() {
    watch("HEAD");
    if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
        watch(&branch);
    }
    let revision = git(&["rev-parse", "--verify", "HEAD"]);
    println!(
        "cargo::rustc-env=WFACTORY_REV={}",
        revision.as_deref().unwrap_or("unknown")
    );
}
