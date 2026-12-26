use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{ScriptTool, StartedBy};

const GIT_FOLDER: &str = ".git";
const PROGRAMS_ARE_FOUND_BY: &str = "PATH";
const NAMES_ANOTHER_REPOSITORY: [&str; 4] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
];
const INTO_THE_INDEX: [&[&str]; 2] = [&["init", "-q"], &["add", "--all", "--force"]];

#[derive(Debug)]
pub(super) struct Fixture {
    _removed_at_the_end: tempfile::TempDir,
    pub(super) top: PathBuf,
    pub(super) tool: ScriptTool,
    pub(super) env: BTreeMap<String, Option<String>>,
}

impl Fixture {
    pub(super) fn of(folder: &Path, checkout: &Path, tool: &ScriptTool) -> Result<Fixture, String> {
        let cannot = |what: &str, at: &Path, error: std::io::Error| {
            format!("cannot {what} {}: {error}", at.display())
        };
        let checkout = checkout
            .canonicalize()
            .map_err(|error| cannot("read", checkout, error))?;
        let from = checkout
            .join(folder)
            .canonicalize()
            .map_err(|error| cannot("read its folder", folder, error))?;
        if checkout.starts_with(&from) {
            return Err(format!(
                "its folder {} holds the whole checkout: name one that holds only fixture files, or leave folder out to run in the checkout",
                folder.display()
            ));
        }
        let made = tempfile::Builder::new()
            .prefix("wf-tool-example-")
            .tempdir()
            .map_err(|error| cannot("make a copy of", folder, error))?;
        let top = made
            .path()
            .canonicalize()
            .map_err(|error| cannot("read", made.path(), error))?;
        if top.starts_with(&checkout) {
            return Err(format!(
                "the copy of its folder would lie inside the checkout, at {}: set TMPDIR to a folder outside",
                top.display()
            ));
        }
        copy_all(&from, &top)?;
        let started_by = started_in(&top, &checkout, &tool.started_by)?;
        for args in INTO_THE_INDEX {
            git(&top, args)?;
        }
        Ok(Fixture {
            _removed_at_the_end: made,
            top,
            tool: ScriptTool {
                started_by,
                ..tool.clone()
            },
            env: without_ways_back_to(&checkout),
        })
    }
}

fn copy_all(from: &Path, to: &Path) -> Result<(), String> {
    let cannot =
        |error: std::io::Error| format!("cannot copy its folder {}: {error}", from.display());
    for entry in std::fs::read_dir(from).map_err(cannot)? {
        let entry = entry.map_err(cannot)?;
        let kind = entry.file_type().map_err(cannot)?;
        let (path, copy) = (entry.path(), to.join(entry.file_name()));
        if entry.file_name() == GIT_FOLDER {
            continue;
        }
        if kind.is_dir() {
            std::fs::create_dir(&copy).map_err(cannot)?;
            copy_all(&path, &copy)?;
        } else if kind.is_symlink() {
            let target = std::fs::read_link(&path).map_err(cannot)?;
            if target.is_absolute() {
                return Err(format!(
                    "{} in its folder is a link to an absolute path, which leads out of the copy: make it a relative link or a file",
                    path.display()
                ));
            }
            std::os::unix::fs::symlink(target, &copy).map_err(cannot)?;
        } else if kind.is_file() {
            std::fs::copy(&path, &copy).map_err(cannot)?;
        } else {
            return Err(format!(
                "{} in its folder is no file, folder or link",
                path.display()
            ));
        }
    }
    Ok(())
}

fn started_in(top: &Path, checkout: &Path, by: &StartedBy) -> Result<StartedBy, String> {
    let copied = |script: &Path| {
        script_in(top, checkout, script)
            .map_err(|error| format!("cannot copy {}: {error}", script.display()))
    };
    if let StartedBy::Script(script) = by {
        return copied(script).map(StartedBy::Script);
    }
    if let Some(script) = by.files(checkout).first() {
        let within = script.strip_prefix(checkout).unwrap_or(script);
        if !top.join(within).exists() {
            copied(script)?;
        }
    }
    Ok(by.clone())
}

fn script_in(top: &Path, checkout: &Path, script: &Path) -> std::io::Result<PathBuf> {
    let folder = script.parent().unwrap_or(checkout).canonicalize()?;
    let Ok(within) = folder.strip_prefix(checkout) else {
        return Ok(script.to_path_buf());
    };
    let copy = top
        .join(within)
        .join(script.file_name().unwrap_or_default());
    os::write_program(&copy, std::fs::read(script)?)?;
    Ok(copy)
}

fn git(top: &Path, args: &[&str]) -> Result<(), String> {
    let mut command = Command::new("git");
    command.args(args).current_dir(top);
    for name in NAMES_ANOTHER_REPOSITORY {
        command.env_remove(name);
    }
    let ran = command
        .output()
        .map_err(|error| format!("cannot run git in the copy of its folder: {error}"))?;
    if ran.status.success() {
        return Ok(());
    }
    Err(format!(
        "git {} failed in the copy of its folder: {}",
        args.join(" "),
        String::from_utf8_lossy(&ran.stderr).trim()
    ))
}

fn without_ways_back_to(checkout: &Path) -> BTreeMap<String, Option<String>> {
    let mut env: BTreeMap<String, Option<String>> = std::env::vars_os()
        .filter(|(name, value)| {
            name != PROGRAMS_ARE_FOUND_BY && names_a_path_in(checkout, value.as_bytes())
        })
        .filter_map(|(name, _)| name.into_string().ok())
        .chain(NAMES_ANOTHER_REPOSITORY.map(String::from))
        .map(|name| (name, None))
        .collect();
    if let Some(path) = std::env::var_os(PROGRAMS_ARE_FOUND_BY) {
        env.insert(
            PROGRAMS_ARE_FOUND_BY.to_owned(),
            outside_of(checkout, &path),
        );
    }
    env
}

fn names_a_path_in(checkout: &Path, value: &[u8]) -> bool {
    let starts = (0..value.len()).filter(|at| value[*at] == b'/');
    starts.map(|start| &value[start..]).any(|text| {
        let ends = (1..=text.len()).filter(|end| {
            text.get(*end)
                .is_none_or(|next| next.is_ascii() && !next.is_ascii_alphanumeric())
        });
        for end in ends {
            match Path::new(OsStr::from_bytes(&text[..end])).canonicalize() {
                Ok(path) if path.starts_with(checkout) => return true,
                Err(_) if text.get(end) == Some(&b'/') => return false,
                _ => {}
            }
        }
        false
    })
}

fn outside_of(checkout: &Path, path: &OsStr) -> Option<String> {
    let kept: Vec<PathBuf> = std::env::split_paths(path)
        .filter(|entry| !lies_in(checkout, entry))
        .collect();
    let joined = std::env::join_paths(&kept).ok()?;
    (!kept.is_empty()).then(|| joined.to_string_lossy().into_owned())
}

fn lies_in(checkout: &Path, entry: &Path) -> bool {
    entry.is_absolute()
        && entry
            .ancestors()
            .find_map(|part| part.canonicalize().ok())
            .is_some_and(|resolved| resolved.starts_with(checkout))
}
