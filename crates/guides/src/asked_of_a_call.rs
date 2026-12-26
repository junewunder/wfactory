use std::path::{Path, PathBuf};

use crate::cues::ran::{Below, by_a_past_command};
use crate::cues::{Read, Started, commands, paths, reads};
use crate::guide::Guide;

impl Guide {
    pub fn is_called_for_by_reading(&self, file_in_checkout: &Path) -> bool {
        paths::matching(self.folder(), self.called_for_by(reads::KIND.key))(file_in_checkout)
    }

    pub fn is_called_for_by_running(&self, command: &str, folder: &Path, top: &Path) -> bool {
        let in_the_tree = |place: PathBuf| {
            let seen_at = os::where_it_is_or_would_be(&place);
            let place = seen_at.strip_prefix(top).ok()?.to_path_buf();
            Some(Below {
                top: top.to_path_buf(),
                place,
                seen_at,
            })
        };
        by_a_past_command(command, folder).iter().any(|ran| {
            let started = Started::by(ran, &in_the_tree);
            let runs_one = self
                .called_for_by(commands::KIND.key)
                .iter()
                .any(|written| started.runs_for(self, written));
            runs_one
                || Read::by(ran, &in_the_tree)
                    .iter()
                    .any(|read| self.is_called_for_by_reading(read.matched()))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::guide::Guide;

    fn guide(front: &str) -> Guide {
        let text = format!("+++\ncue = \"One line.\"\n{front}\n+++\n\nDo this.\n");
        Guide::read(Path::new("guides/one.md"), &text).unwrap()
    }

    #[test]
    fn a_past_call_calls_for_a_guide_by_its_command_or_the_file_it_reads() {
        let pushes = guide("commands = [\"git push\"]");
        let reads = guide("reads = [\"vendor/**\"]");
        let ran = |guide: &Guide, command: &str| {
            guide.is_called_for_by_running(command, Path::new("/gone/a"), Path::new("/gone"))
        };
        assert!(ran(&pushes, "cd b && git push --force"));
        assert!(!ran(&pushes, "git pull"));
        assert!(!ran(&pushes, "cd /elsewhere && git push"));
        assert!(ran(&reads, "cat ../vendor/x.rs"));
        assert!(!ran(&reads, "cat vendor/x.rs"));
        assert!(reads.is_called_for_by_reading(Path::new("vendor/x.rs")));
        assert!(!pushes.is_called_for_by_reading(Path::new("vendor/x.rs")));
    }
}
