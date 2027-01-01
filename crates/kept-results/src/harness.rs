use std::path::{Path, PathBuf};
use std::process::Command;

#[doc = "The builds of a repository's harness that may keep results, the first one that answers being used."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Harness {
    pub(crate) programs: Vec<PathBuf>,
    pub(crate) checkout: PathBuf,
    pub(crate) state_dir: Option<PathBuf>,
}

impl Harness {
    #[doc = "The harness built at `binary`, a path such as `harness/target/release/NAME` below the top of the repository that holds `checkout`: this work tree's build, or else the main checkout's."]
    pub fn built_at(checkout: impl AsRef<Path>, binary: impl AsRef<Path>) -> Harness {
        let checkout = checkout.as_ref();
        let top = git_path(checkout, &["rev-parse", "--show-toplevel"]);
        let main = git_path(checkout, &git_places::absolute(&["--git-common-dir"]))
            .and_then(|common| common.parent().map(Path::to_path_buf));
        let mut programs: Vec<PathBuf> = [top, main]
            .into_iter()
            .flatten()
            .map(|folder| folder.join(binary.as_ref()))
            .filter(|program| program.is_file())
            .collect();
        programs.dedup();
        Harness {
            programs,
            checkout: checkout.to_path_buf(),
            state_dir: None,
        }
    }

    #[doc = "The harness that is the program `program`, run in `checkout`."]
    pub fn program(checkout: impl AsRef<Path>, program: impl AsRef<Path>) -> Harness {
        Harness {
            programs: vec![program.as_ref().to_path_buf()],
            checkout: checkout.as_ref().to_path_buf(),
            state_dir: None,
        }
    }

    #[doc = "Keeps results in this state directory, and not in the one the harness finds from the checkout."]
    #[must_use]
    pub fn state_dir(mut self, state_dir: impl AsRef<Path>) -> Harness {
        self.state_dir = Some(state_dir.as_ref().to_path_buf());
        self
    }

    #[doc = "No harness: every result is made, and none is kept."]
    pub fn none() -> Harness {
        Harness {
            programs: Vec::new(),
            checkout: PathBuf::from("."),
            state_dir: None,
        }
    }
}

fn git_path(checkout: &Path, args: &[&str]) -> Option<PathBuf> {
    let output = Command::new("git")
        .arg("-C")
        .arg(checkout)
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let text = String::from_utf8(output.stdout).ok()?;
    Some(PathBuf::from(text.trim_end_matches('\n')))
}
