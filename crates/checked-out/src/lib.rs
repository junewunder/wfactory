use std::path::{Path, PathBuf};
use std::process::Command;

use proc_macro::TokenStream;

const NO_COMMIT: &str = "unknown";
const THIS_SOURCE: &str = file!();
const THIS_SOURCE_IN_ITS_CHECKOUT: &str = "crates/checked-out/src/lib.rs";
const CHANGES_WITH_THE_CHECKOUTS_PATH: &str = "WFACTORY_CHECKOUT";

#[proc_macro]
pub fn commit(_: TokenStream) -> TokenStream {
    let expanded = match checkout_being_built().and_then(|root| CheckedOut::of(&root.join(".git")))
    {
        Ok(checked_out) => checked_out.expression(),
        Err(why) => format!("::core::compile_error!({why:?})"),
    };
    expanded.parse().unwrap_or_default()
}

fn checkout_being_built() -> Result<PathBuf, String> {
    let source = std::env::current_dir()
        .map_err(|error| format!("the directory rustc runs in cannot be read: {error}"))?
        .join(THIS_SOURCE);
    source
        .is_file()
        .then(|| {
            source
                .ancestors()
                .find(|root| root.join(THIS_SOURCE_IN_ITS_CHECKOUT) == source)
        })
        .flatten()
        .map(Path::to_owned)
        .ok_or_else(|| {
            format!(
                "{} is not {THIS_SOURCE_IN_ITS_CHECKOUT} of a wfactory checkout, so this program cannot tell which commit it is built from: build without --remap-path-prefix, which hides where the sources are",
                source.display()
            )
        })
}

struct CheckedOut {
    commit: String,
    changes_with_it: Vec<PathBuf>,
}

impl CheckedOut {
    fn of(git_dir: &Path) -> Result<CheckedOut, String> {
        if !git_dir.exists() {
            return Ok(CheckedOut {
                commit: String::from(NO_COMMIT),
                changes_with_it: Vec::new(),
            });
        }
        let git = |args: &[&str]| answer(git_dir, args);
        let commit = git(&["rev-parse", "--verify", "HEAD"]).map_err(|why| {
            format!(
                "{} is there but names no commit ({why}), and cargo could not see when it does, so this program would go on naming none: commit once if nothing is committed yet, else make git rev-parse HEAD work there",
                git_dir.display()
            )
        })?;
        let folder = |which: &str| {
            git(&["rev-parse", which])
                .and_then(|shown| std::path::absolute(shown).map_err(|error| error.to_string()))
                .map_err(|why| {
                    format!(
                        "git rev-parse {which} fails in {}: {why}",
                        git_dir.display()
                    )
                })
        };
        let own = folder("--git-dir")?;
        let shared = folder("--git-common-dir")?;
        let mut changes_with_it = vec![own.join("HEAD")];
        let tables: Vec<PathBuf> = [&own, &shared]
            .map(|folder| folder.join("reftable/tables.list"))
            .into_iter()
            .filter(|list| list.is_file())
            .collect();
        if tables.is_empty()
            && let Ok(branch) = git(&["symbolic-ref", "-q", "HEAD"])
        {
            changes_with_it.push(moves_with(&shared, &branch)?);
        }
        changes_with_it.extend(tables);
        Ok(CheckedOut {
            commit,
            changes_with_it,
        })
    }

    fn expression(&self) -> String {
        let tracked: String = self
            .changes_with_it
            .iter()
            .map(|file| format!("const _: &[u8] = ::core::include_bytes!({file:?});"))
            .collect();
        let moved = if Path::new(THIS_SOURCE).is_relative() {
            format!(
                "const _: ::core::option::Option<&str> = ::core::option_env!({CHANGES_WITH_THE_CHECKOUTS_PATH:?});"
            )
        } else {
            String::new()
        };
        format!("{{ {tracked} {moved} {:?} }}", self.commit)
    }
}

fn moves_with(shared: &Path, branch: &str) -> Result<PathBuf, String> {
    [shared.join(branch), shared.join("logs").join(branch)]
        .into_iter()
        .find(|file| file.is_file())
        .ok_or_else(|| {
            format!(
                "{} keeps {branch} packed and has no log of it, so cargo could not see the next commit and this program would name an old one: run git checkout --detach there, or commit once",
                shared.display()
            )
        })
}

fn answer(git_dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .arg("--git-dir")
        .arg(git_dir)
        .args(args)
        .env_remove("GIT_COMMON_DIR")
        .output()
        .map_err(|error| format!("git does not run: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    String::from_utf8(output.stdout)
        .map(|said| said.trim().to_owned())
        .map_err(|error| error.to_string())
}
