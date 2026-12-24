use std::path::{Path, PathBuf};
use std::process::Command;

use proc_macro::TokenStream;

const NO_COMMIT: &str = "unknown";

#[proc_macro]
pub fn commit(_: TokenStream) -> TokenStream {
    let git_dir = Path::new(env!("PACKAGE_IN_THIS_CHECKOUT")).join("../../.git");
    let expanded = match CheckedOut::of(&git_dir) {
        Ok(checked_out) => checked_out.expression(),
        Err(why) => format!("::core::compile_error!({why:?})"),
    };
    expanded.parse().unwrap_or_default()
}

struct CheckedOut {
    commit: String,
    changes_with_it: Vec<PathBuf>,
}

impl CheckedOut {
    fn of(git_dir: &Path) -> Result<CheckedOut, String> {
        let git = |args: &[&str]| answer(git_dir, args);
        let Some(commit) = git(&["rev-parse", "--verify", "HEAD"]) else {
            return Ok(CheckedOut {
                commit: String::from(NO_COMMIT),
                changes_with_it: Vec::new(),
            });
        };
        let folder = |which: &str| {
            git(&["rev-parse", "--path-format=absolute", which])
                .map(PathBuf::from)
                .ok_or_else(|| format!("git rev-parse {which} fails in {}", git_dir.display()))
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
            && let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"])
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
        format!("{{ {tracked} {:?} }}", self.commit)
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

fn answer(git_dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("--git-dir")
        .arg(git_dir)
        .args(args)
        .env_remove("GIT_COMMON_DIR")
        .output()
        .ok()?;
    output.status.success().then_some(())?;
    Some(String::from_utf8(output.stdout).ok()?.trim().to_owned())
}
