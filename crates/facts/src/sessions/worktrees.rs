use std::path::{Path, PathBuf};

use wf::report::checkout::CheckoutFolders;

pub(super) struct Worktrees {
    of_the_checkout: Vec<PathBuf>,
    state_dir: PathBuf,
}

fn resolved(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

impl Worktrees {
    pub(super) fn of(checkout: &CheckoutFolders, state_dir: &Path) -> Worktrees {
        let with_transcripts = checkout.read.iter().map(|read| &read.worktree);
        Worktrees {
            of_the_checkout: with_transcripts
                .chain(&checkout.worktrees_without_transcripts)
                .map(|worktree| resolved(Path::new(worktree)))
                .collect(),
            state_dir: resolved(state_dir),
        }
    }

    pub(super) fn hold(&self, folder: &Path) -> bool {
        let folder = resolved(folder);
        !folder.starts_with(&self.state_dir)
            && self.of_the_checkout.iter().any(|worktree| {
                folder.starts_with(worktree)
                    && folder
                        .ancestors()
                        .take_while(|above| above != worktree)
                        .all(|above| !os::has_checkout(above))
            })
    }
}

#[cfg(test)]
mod tests {
    use wf::report::checkout::CheckoutFolders;

    use super::Worktrees;

    #[test]
    fn a_folder_belongs_to_the_checkout_unless_it_is_in_the_state_directory_or_another_clone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for folder in [
            "w/.git/refs",
            "w/src/.git",
            "w/.wf/work/unit-1",
            "w/clone/.git/refs",
            "w2",
        ] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let checkout = CheckoutFolders {
            worktrees_without_transcripts: vec![root.join("w").display().to_string()],
            ..CheckoutFolders::default()
        };
        let worktrees = Worktrees::of(&checkout, &root.join("w/.wf"));
        for (folder, held) in [
            ("w", true),
            ("w/src", true),
            ("w/src/below", true),
            ("w/removed", true),
            ("w/.wf/work/unit-1", false),
            ("w/clone", false),
            ("w2", false),
        ] {
            assert_eq!(worktrees.hold(&root.join(folder)), held, "{folder}");
        }
    }
}
