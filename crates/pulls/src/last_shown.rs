use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::Context;
use lane::SessionIds;

use crate::judged::Shown;

const FOLDER: &str = "pull-requests-shown";
const NO_SESSION: &str = "by-hand";

pub struct LastShown {
    of_the_pull_request: PathBuf,
    session: String,
}

impl LastShown {
    pub fn to_this_session(state_dir: &Path, number: u64) -> LastShown {
        let session = SessionIds::of(|name| std::env::var(name).ok()).holder();
        LastShown::to(session.as_deref(), state_dir, number)
    }

    fn to(session: Option<&str>, state_dir: &Path, number: u64) -> LastShown {
        let plain = |c: char| match c.is_ascii_alphanumeric() {
            true => c,
            false => '-',
        };
        LastShown {
            of_the_pull_request: state_dir.join(FOLDER).join(number.to_string()),
            session: session.unwrap_or(NO_SESSION).chars().map(plain).collect(),
        }
    }

    fn file(&self) -> PathBuf {
        self.of_the_pull_request.join(&self.session)
    }

    pub fn keep(&self, shown: &Shown) -> anyhow::Result<()> {
        if !shown.is_open() {
            return self.forget();
        }
        std::fs::create_dir_all(&self.of_the_pull_request)
            .and_then(|()| std::fs::write(self.file(), &shown.head))
            .with_context(|| {
                format!(
                    "cannot keep in {} which commit was shown, which a merge compares",
                    self.file().display()
                )
            })
    }

    pub fn head(&self) -> anyhow::Result<Option<String>> {
        match std::fs::read_to_string(self.file()) {
            Ok(head) => Ok(Some(head)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => {
                Err(error).with_context(|| format!("cannot read {}", self.file().display()))
            }
        }
    }

    pub fn forget(&self) -> anyhow::Result<()> {
        match std::fs::remove_dir_all(&self.of_the_pull_request) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error)
                .with_context(|| format!("cannot remove {}", self.of_the_pull_request.display())),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LastShown;
    use crate::judged::{LeftOut, Shown};

    fn shown(head: &str, state: &str) -> Shown {
        Shown {
            number: 7,
            url: String::new(),
            title: None,
            state: state.to_owned(),
            head: head.to_owned(),
            in_the_way: Vec::new(),
            not_in_the_way: Vec::new(),
            not_known: Vec::new(),
            left_out: LeftOut::default(),
        }
    }

    #[test]
    fn what_another_session_was_shown_does_not_count_for_this_one() {
        let dir = tempfile::tempdir().unwrap();
        let one = LastShown::to(Some("one/1"), dir.path(), 7);
        let other = LastShown::to(Some("other"), dir.path(), 7);
        one.keep(&shown("c1", "OPEN")).unwrap();
        assert_eq!(other.head().unwrap(), None);
        other.keep(&shown("c2", "OPEN")).unwrap();
        assert_eq!(one.head().unwrap().as_deref(), Some("c1"));
        one.keep(&shown("c2", "MERGED")).unwrap();
        assert_eq!(other.head().unwrap(), None);
    }
}
