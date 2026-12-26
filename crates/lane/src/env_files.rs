use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use secrets::Secrets;

use crate::DEFAULT_GIT_LIMIT;
use crate::git::{Git, ToolError, failed};
use crate::kept_out::listed_words_but_for_addresses;

const IN_NO_WORK_TREE: [&str; 2] = ["not a git repository", "must be run in a work tree"];
const ENV_FILES: [&str; 2] = [":(glob)**/*.env", ":(glob)**/.env.*"];

pub fn secrets_near<'a>(places: impl IntoIterator<Item = &'a Path>) -> Secrets {
    let git = Git::limited_to(DEFAULT_GIT_LIMIT);
    let mut trees = BTreeSet::new();
    for place in places {
        match trees_at(&git, place) {
            Ok(found) => trees.extend(found),
            Err(error) => log_not_read(place, &error),
        }
    }
    let mut texts = Vec::new();
    for tree in &trees {
        match ignored_env_files(&git, tree) {
            Ok(files) => texts.extend(files.iter().filter_map(|file| {
                std::fs::read(file)
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    .map_err(|error| log_not_read(file, &error))
                    .ok()
            })),
            Err(error) => log_not_read(tree, &error),
        }
    }
    trees
        .iter()
        .map(|tree| listed_words_but_for_addresses(tree).hidden())
        .fold(
            Secrets::of_env_files(texts.iter().map(String::as_str)),
            |all, listed| all.and(&listed),
        )
}

fn log_not_read(path: &Path, error: &dyn std::fmt::Display) {
    tracing::warn!(
        name: "secrets.env_files_not_read",
        path = %path.display(),
        %error,
        "secrets.env_files_not_read"
    );
}

fn trees_at(git: &Git, place: &Path) -> Result<Vec<PathBuf>, ToolError> {
    let Some(folder) = place.ancestors().find(|folder| folder.is_dir()) else {
        return Ok(Vec::new());
    };
    let Some(own) = top_of(git, folder)? else {
        return Ok(Vec::new());
    };
    let listed = git.bytes(&own, &["worktree", "list", "--porcelain", "-z"], None)?;
    let main = listed
        .split(|byte| *byte == 0)
        .next()
        .and_then(|first| first.strip_prefix(b"worktree "))
        .map(|path| Path::new(OsStr::from_bytes(path)))
        .filter(|path| path.is_dir());
    let main = match main {
        Some(main) => top_of(git, main)?,
        None => None,
    };
    Ok([Some(own), main].into_iter().flatten().collect())
}

fn top_of(git: &Git, folder: &Path) -> Result<Option<PathBuf>, ToolError> {
    let args = ["rev-parse", "--show-toplevel"];
    let ran = git.ran(folder, &args)?;
    if ran.code == Some(0) {
        return Ok(Some(PathBuf::from(ran.stdout.trim_end_matches('\n'))));
    }
    if IN_NO_WORK_TREE.iter().any(|why| ran.stderr.contains(why)) {
        return Ok(None);
    }
    Err(failed(folder, &args, &ran))
}

fn ignored_env_files(git: &Git, tree: &Path) -> Result<Vec<PathBuf>, ToolError> {
    let mut args = vec![
        "ls-files",
        "-z",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--",
    ];
    args.extend(ENV_FILES);
    let listed = git.bytes(tree, &args, None)?;
    Ok(listed
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty() && !name.ends_with(b"/"))
        .map(|name| tree.join(OsStr::from_bytes(name)))
        .filter(|file| file.is_file())
        .collect())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::secrets_near;
    use crate::git::{AUTHOR, Git};

    fn written(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn only_ignored_env_files_of_a_checkout_and_its_main_one_are_read_also_from_a_removed_folder() {
        let held = tempfile::tempdir().unwrap();
        let (main, linked) = (held.path().join("main"), held.path().join("linked"));
        written(&main.join(".gitignore"), ".env\n.env.local\nprivate/\n");
        written(&main.join(".env"), "PHRASE=plum-otter-lantern\n");
        written(&main.join("app/.env.local"), "PHRASE=quiet-maple-drum\n");
        written(&main.join("private/deep/.env"), "PHRASE=amber-fjord-kite\n");
        written(&main.join(".env.example"), "PHRASE=tracked-sample-words\n");
        let git = Git::limited_to(crate::DEFAULT_GIT_LIMIT);
        git.run(&main, &["init", "-q"]).unwrap();
        git.run(&main, &["add", "."]).unwrap();
        let mut commit = AUTHOR.to_vec();
        commit.extend(["commit", "-q", "-m", "first"]);
        git.run(&main, &commit).unwrap();
        let linked_text = linked.display().to_string();
        git.run(&main, &["worktree", "add", "-q", "--detach", &linked_text])
            .unwrap();
        written(&linked.join(".env"), "PHRASE=north-velvet-spoon\n");

        let said = "plum-otter-lantern quiet-maple-drum amber-fjord-kite tracked-sample-words north-velvet-spoon";
        let from_main = "(hidden) (hidden) (hidden) tracked-sample-words north-velvet-spoon";
        assert_eq!(secrets_near([main.as_path()]).hide(said), from_main);
        assert_eq!(
            secrets_near([main.join("app/gone/deeper").as_path()]).hide(said),
            from_main
        );
        assert_eq!(
            secrets_near([linked.as_path()]).hide(said),
            "(hidden) (hidden) (hidden) tracked-sample-words (hidden)"
        );
        assert_eq!(secrets_near([held.path()]).hide(said), said);
    }
}
