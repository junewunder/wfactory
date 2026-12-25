use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use wf::anyhow::{self, Context, bail, ensure};
use wf::{Factory, Hand, PrepareTree, SignedDuration, clap};

use crate::red_tip::TIP;

const FUNCTION: &str = "compiled-dependencies";
const COMMAND: &str = "compile-dependencies";
const COMMIT: &str = "commit";
const KEY: &str = "key";
const LOOKS_EVERY: SignedDuration = SignedDuration::from_mins(10);
const MEMORY_NEEDED: &str = "4G";

const TARGET: &str = "target";
const PROFILE: &str = "debug";
const TAG: &str = "CACHEDIR.TAG";
const UNITS: &str = "build";
const ARRIVING: &str = "arriving";

const LOCK: &str = "Cargo.lock";
const MANIFEST: &str = "Cargo.toml";
const CARGO_CONFIG: &str = ".cargo/config.toml";
const PINS_THE_FEATURES: &str = "crates/same-features/Cargo.toml";
const NO_CODE: &str = "fn main() {}\n";
const BUILDS: [&[&str]; 3] = [
    &["build", "--locked", "--package", "xtask"],
    &[
        "test",
        "--no-run",
        "--locked",
        "--workspace",
        "--lib",
        "--bins",
    ],
    &["clippy", "--locked", "--workspace", "--all-targets"],
];

type CopyFile = fn(&Path, &Path) -> std::io::Result<()>;

struct Folder(PathBuf);

impl Folder {
    fn of(checkout: &Path) -> Folder {
        Folder(checkout.join(TARGET).join(FUNCTION))
    }

    fn ready(&self) -> PathBuf {
        self.0.join("ready")
    }

    fn key(&self) -> Option<String> {
        std::fs::read_to_string(self.ready().join(KEY)).ok()
    }

    fn lock_file(&self, name: &str) -> std::io::Result<File> {
        std::fs::create_dir_all(&self.0)?;
        File::options()
            .create(true)
            .append(true)
            .open(self.0.join(name))
    }

    fn read_by_copies(&self) -> std::io::Result<File> {
        self.lock_file("copies.lock")
    }

    fn held_by_a_build(&self) -> std::io::Result<File> {
        self.lock_file("build.lock")
    }

    fn replace(&self, made: &Path) -> anyhow::Result<()> {
        let old = self.0.join("old");
        remove(&old)?;
        let copies = self.read_by_copies()?;
        copies.lock()?;
        if self.ready().exists() {
            std::fs::rename(self.ready(), &old)?;
        }
        std::fs::rename(made, self.ready())?;
        copies.unlock()?;
        remove(&old)
    }
}

pub fn register(factory: Factory) -> Factory {
    factory
        .prepare(|at| {
            give(at, os::copy_sharing_blocks);
            Ok(())
        })
        .every(FUNCTION, LOOKS_EVERY, |hand| {
            compile_what_moved(hand).map_err(|error| format!("{error:#}"))
        })
        .command(
            clap::Command::new(COMMAND)
                .about("Compile the dependencies of a commit into the folder that new work trees copy: the scheduled function compiled-dependencies runs this as a job")
                .arg(clap::Arg::new(COMMIT).required(true))
                .arg(clap::Arg::new(KEY).required(true))
                .hide(true),
            |matches, hand| {
                let given = |name: &str| {
                    matches
                        .get_one::<String>(name)
                        .with_context(|| format!("{COMMAND} needs {name}"))
                };
                compile(hand.root()?, given(COMMIT)?, given(KEY)?)
            },
        )
}

fn give(at: &PrepareTree<'_>, copy_file: CopyFile) {
    let tree = at.tree.display();
    match copied_into(at.tree, &Folder::of(at.checkout), copy_file) {
        Ok(Given::Copied) => {
            tracing::info!(name: "tree.given_dependencies", %tree, "tree.given_dependencies");
        }
        Ok(Given::HasItsOwn) => {}
        Err(why) => {
            tracing::info!(name: "tree.starts_empty", %tree, why = %format!("{why:#}"), "tree.starts_empty");
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Given {
    Copied,
    HasItsOwn,
}

fn copied_into(tree: &Path, folder: &Folder, copy_file: CopyFile) -> anyhow::Result<Given> {
    let target = tree.join(TARGET);
    if target.join(PROFILE).exists() {
        return Ok(Given::HasItsOwn);
    }
    let ready = folder.ready();
    ensure!(
        ready.is_dir(),
        "there are no compiled dependencies in {}: the scheduled function {FUNCTION} compiles them where the file system can share blocks between files",
        ready.display()
    );
    let copies = folder.read_by_copies()?;
    copies
        .try_lock_shared()
        .context("the compiled dependencies are being replaced at this moment")?;
    let arriving = target.join(ARRIVING);
    remove(&arriving)?;
    let copied = copy_all(&ready.join(TARGET), &arriving, copy_file).and_then(|()| {
        std::fs::rename(arriving.join(TAG), target.join(TAG))?;
        std::fs::rename(arriving.join(PROFILE), target.join(PROFILE))?;
        Ok(())
    });
    copies.unlock()?;
    remove(&arriving)?;
    copied.map(|()| Given::Copied)
}

fn copy_all(from: &Path, to: &Path, copy_file: CopyFile) -> anyhow::Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("cannot create {}", to.display()))?;
    let entries = std::fs::read_dir(from);
    for entry in entries.with_context(|| format!("cannot read {}", from.display()))? {
        let entry = entry?;
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type()?.is_dir() {
            copy_all(&from, &to, copy_file)?;
        } else {
            copy_file(&from, &to)
                .with_context(|| format!("cannot copy {} by sharing its blocks", from.display()))?;
        }
    }
    Ok(())
}

fn remove(folder: &Path) -> anyhow::Result<()> {
    match std::fs::remove_dir_all(folder) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).with_context(|| format!("cannot remove {}", folder.display()))
        }
        _ => Ok(()),
    }
}

fn compile_what_moved(hand: &mut Hand<'_>) -> anyhow::Result<()> {
    let root = hand.root()?;
    let Some((commit, key)) = wanted(root)? else {
        return Ok(());
    };
    let folder = Folder::of(root);
    if folder.key().as_ref() == Some(&key)
        || folder.held_by_a_build()?.try_lock().is_err()
        || !can_share_blocks(&folder)?
    {
        return Ok(());
    }
    let this = wf::executable().map_err(|why| anyhow::anyhow!("{why}"))?;
    let mut start = Command::new(&this);
    start
        .args(["job", "start", "--memory-needed", MEMORY_NEEDED, "--dir"])
        .arg(root)
        .arg("--")
        .arg(&this)
        .args([COMMAND, &commit, &key])
        .env(lane::WF_STATE_DIR, hand.state_dir());
    said(&mut start, root).map(drop)
}

fn can_share_blocks(folder: &Folder) -> anyhow::Result<bool> {
    let [from, to] = ["probe", "probe-copy"].map(|name| folder.0.join(name));
    if to.exists() {
        std::fs::remove_file(&to)?;
    }
    std::fs::write(&from, NO_CODE)?;
    let shared = os::copy_sharing_blocks(&from, &to).is_ok();
    if shared {
        std::fs::remove_file(&to)?;
    }
    std::fs::remove_file(&from)?;
    Ok(shared)
}

fn wanted(root: &Path) -> anyhow::Result<Option<(String, String)>> {
    let Ok(commit) = git(root, &["rev-parse", "--verify", "--quiet", TIP]) else {
        return Ok(None);
    };
    let commit = commit.trim().to_owned();
    let listed = files_at(root, &commit)?;
    let of_a_workspace = [LOCK, MANIFEST, CARGO_CONFIG, PINS_THE_FEATURES];
    if !of_a_workspace
        .iter()
        .all(|file| listed.iter().any(|path| path == file))
    {
        return Ok(None);
    }
    let [lock, manifest, config, features] =
        of_a_workspace.map(|file| file_at(root, &commit, file));
    let toolchain = said(Command::new("rustc").arg("-vV"), root)?;
    let key = key_of(&lock?, &manifest?, &[&config?, &features?, &toolchain])?;
    Ok(Some((commit, key)))
}

fn key_of(lock: &str, manifest: &str, whole: &[&str]) -> anyhow::Result<String> {
    let mut manifest: toml::Table = manifest.parse()?;
    if let Some(workspace) = manifest
        .get_mut("workspace")
        .and_then(toml::Value::as_table_mut)
    {
        workspace.remove("members");
        if let Some(needed) = workspace
            .get_mut("dependencies")
            .and_then(toml::Value::as_table_mut)
        {
            needed.retain(|_, needed| needed.get("path").is_none());
        }
    }
    let from_elsewhere: Vec<String> = packages(lock)?
        .iter()
        .filter(|package| package.contains_key("source"))
        .map(toml::Table::to_string)
        .collect();
    let read = wf::json!([from_elsewhere, manifest.to_string(), whole]);
    Ok(crate::arm::sha256(&read.to_string()))
}

fn packages(lock: &str) -> anyhow::Result<Vec<toml::Table>> {
    let lock: toml::Table = lock.parse()?;
    lock.get("package")
        .and_then(toml::Value::as_array)
        .and_then(|all| all.iter().map(|one| one.as_table().cloned()).collect())
        .with_context(|| format!("{LOCK} lists no packages"))
}

fn compile(root: &Path, commit: &str, key: &str) -> anyhow::Result<()> {
    let folder = Folder::of(root);
    let build = folder.held_by_a_build()?;
    if build.try_lock().is_err() {
        bail!("another job is compiling the dependencies");
    }
    let [stub, made] = ["stub", "made"].map(|name| folder.0.join(name));
    remove(&stub)?;
    remove(&made)?;
    write_stub(root, commit, &stub)?;
    for args in BUILDS {
        let ran = Command::new("cargo")
            .args(args)
            .current_dir(&stub)
            .env("CARGO_TARGET_DIR", stub.join(TARGET))
            .stdin(Stdio::null())
            .status()
            .context("cannot run cargo")?;
        ensure!(ran.success(), "cargo {} failed: {ran}", args.join(" "));
    }
    let lock = std::fs::read_to_string(stub.join(LOCK))?;
    keep_dependencies(&stub.join(TARGET), &made.join(TARGET), &lock)?;
    std::fs::write(made.join(KEY), key)?;
    folder.replace(&made)?;
    remove(&stub)?;
    tracing::info!(name: "dependencies.compiled", commit, key, "dependencies.compiled");
    Ok(())
}

fn write_stub(root: &Path, commit: &str, stub: &Path) -> anyhow::Result<()> {
    for path in files_at(root, commit)? {
        let name = Path::new(&path).file_name();
        let text = if path == LOCK || path == CARGO_CONFIG || name == Some(MANIFEST.as_ref()) {
            file_at(root, commit, &path)?
        } else if Path::new(&path)
            .extension()
            .is_some_and(|extension| extension == "rs")
        {
            String::from(NO_CODE)
        } else {
            continue;
        };
        let to = stub.join(&path);
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&to, text).with_context(|| format!("cannot write {}", to.display()))?;
    }
    Ok(())
}

fn keep_dependencies(built: &Path, made: &Path, lock: &str) -> anyhow::Result<()> {
    let own: Vec<toml::Table> = packages(lock)?
        .into_iter()
        .filter(|package| !package.contains_key("source"))
        .collect();
    let units = built.join(PROFILE).join(UNITS);
    let kept = made.join(PROFILE).join(UNITS);
    std::fs::create_dir_all(&kept)?;
    std::fs::rename(built.join(TAG), made.join(TAG))?;
    let entries = std::fs::read_dir(&units).with_context(|| {
        format!(
            "cargo left no {}, so it lays out its build folder in another way than {COMMAND} knows",
            units.display()
        )
    })?;
    for entry in entries {
        let name = entry?.file_name();
        let is_own = own
            .iter()
            .any(|package| package.get("name").and_then(toml::Value::as_str) == name.to_str());
        if !is_own {
            std::fs::rename(units.join(&name), kept.join(&name))?;
        }
    }
    Ok(())
}

fn files_at(root: &Path, commit: &str) -> anyhow::Result<Vec<String>> {
    let listed = git(root, &["ls-tree", "-r", "-z", "--name-only", commit])?;
    Ok(listed
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(String::from)
        .collect())
}

fn file_at(root: &Path, commit: &str, path: &str) -> anyhow::Result<String> {
    git(root, &["show", &format!("{commit}:{path}")])
}

fn git(root: &Path, args: &[&str]) -> anyhow::Result<String> {
    said(Command::new("git").args(args), root)
}

fn said(command: &mut Command, dir: &Path) -> anyhow::Result<String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let output = command
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot run {program}"))?;
    ensure!(
        output.status.success(),
        "{program} failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8(output.stdout)?)
}

#[cfg(test)]
mod tests;
