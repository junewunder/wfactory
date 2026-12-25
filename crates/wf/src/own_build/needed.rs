use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};
use jiff::Timestamp;
use machines::own_build::{Event, State};

use super::{Held, Stamp};
use crate::install::Install;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Needed {
    Nothing,
    PutOff { why: String },
    Build { commit: String },
}

fn git(main: &Path, args: &[&str]) -> anyhow::Result<String> {
    let ran = Command::new("git")
        .arg("--no-optional-locks")
        .args(args)
        .current_dir(main)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("cannot run git in {}", main.display()))?;
    if !ran.status.success() {
        bail!(
            "git {} in {}: {}",
            args.join(" "),
            main.display(),
            String::from_utf8_lossy(&ran.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&ran.stdout).trim_end().to_owned())
}

fn uncommitted(main: &Path) -> anyhow::Result<Option<String>> {
    let changed = git(main, &["status", "--porcelain", "--untracked-files=no"])?;
    Ok(changed.lines().next().map(|first| {
        format!(
            "the main checkout has uncommitted edits, such as {}: commit or undo them, and the build starts",
            first.get(3..).unwrap_or(first)
        )
    }))
}

pub(super) fn release_in(install: &Install, main: &Path) -> PathBuf {
    let releases = install.releases_in(main);
    crate::install::newest_first(releases.iter().cloned())
        .into_iter()
        .next()
        .or_else(|| {
            releases
                .into_iter()
                .find(|release| target_is_beside_a_manifest(release))
        })
        .unwrap_or_else(|| main.join("target/release").join(&install.bin))
}

fn target_is_beside_a_manifest(release: &Path) -> bool {
    release
        .ancestors()
        .nth(3)
        .is_some_and(|folder| folder.join("Cargo.toml").is_file())
}

impl Held {
    fn holds_the_code_at(&self, main: &Path, release: &Path, head: &str) -> bool {
        let placed = self
            .record
            .placed
            .as_ref()
            .filter(|placed| placed.path == release && placed.still_lies_there());
        if let Some(placed) = placed {
            return crate::install::is_the_same_code(main, &placed.commit, head);
        }
        let Some(built) = Stamp::of(release) else {
            return false;
        };
        crate::install::code_changed_at(main)
            .and_then(|changed| Timestamp::try_from(changed).ok())
            .is_none_or(|changed| changed <= built.modified)
    }

    pub(super) fn needs(&mut self, install: &Install, main: &Path) -> anyhow::Result<Needed> {
        let head = git(main, &["rev-parse", "HEAD"])?;
        let attempt = self.record.attempt.as_ref();
        let tried_already = attempt
            .is_some_and(|attempt| crate::install::is_the_same_code(main, &attempt.commit, &head));
        if self.record.state == State::Building {
            return Ok(match attempt {
                Some(attempt) if !tried_already => Needed::PutOff {
                    why: format!(
                        "the build of other code, at {}, is under way: once it ends, the code committed since is built",
                        crate::checks::short(&attempt.commit)
                    ),
                },
                _ => Needed::Nothing,
            });
        }
        let is_current = self.holds_the_code_at(main, &release_in(install, main), &head);
        match (self.record.state, is_current) {
            (State::Failed, true) => {
                self.moves(
                    Event::Lapse,
                    "a build made some other way holds the code now",
                )?;
                return Ok(Needed::Nothing);
            }
            (_, true) => return Ok(Needed::Nothing),
            (State::Failed, false) if tried_already => return Ok(Needed::Nothing),
            (State::Failed | State::InPlace, false) => {
                self.moves(
                    Event::CodeChanged,
                    "the main checkout's code is newer than its build",
                )?;
            }
            (State::Idle | State::Building, false) => {}
        }
        if let Some(holds) = install.strangers(main) {
            return Ok(Needed::PutOff {
                why: format!(
                    "the main checkout holds {holds}, which is not the project's own code"
                ),
            });
        }
        Ok(match uncommitted(main)? {
            Some(why) => Needed::PutOff { why },
            None => Needed::Build { commit: head },
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jobs::JobId;
    use machines::own_build::Event;

    use super::super::{Attempt, Held, Placed, Stamp};
    use super::{Needed, git, release_in};
    use crate::install::Install;

    fn commits(main: &Path, file: &str, holds: &str) -> String {
        std::fs::write(main.join(file), holds).unwrap();
        git(main, &["add", "Cargo.toml", "code.rs", "notes.txt"]).unwrap();
        let author = ["-c", "user.name=test", "-c", "user.email=test@localhost"];
        let commit = ["-c", "commit.gpgsign=false", "commit", "-qm", "a change"];
        git(main, &[&author[..], &commit[..]].concat()).unwrap();
        git(main, &["rev-parse", "HEAD"]).unwrap()
    }

    fn starts(held: &mut Held, commit: &str) {
        held.record.attempt = Some(Attempt {
            commit: commit.to_owned(),
            tag: String::from("a tag"),
            job: JobId(1),
            output: "out".into(),
            ended: None,
        });
        held.moves(Event::Start, "a test").unwrap();
    }

    #[test]
    fn a_failed_build_waits_for_other_code_and_one_in_place_for_newer_code() {
        let dir = tempfile::tempdir().unwrap();
        let main = &dir.path().join("repo");
        std::fs::create_dir(main).unwrap();
        git(main, &["init", "-q", "-b", "main"]).unwrap();
        for file in ["Cargo.toml", "code.rs", "notes.txt"] {
            std::fs::write(main.join(file), "").unwrap();
        }
        let first = commits(main, "code.rs", "first");
        let install = Install {
            name: String::from("x"),
            manifest: String::from("Cargo.toml"),
            bin: String::from("x"),
            remote: String::from("origin"),
            codex_homes: Vec::new(),
        };
        let mut held = Held::take(&dir.path().join("state")).unwrap();
        let needs = |held: &mut Held| held.needs(&install, main).unwrap();
        assert_eq!(
            needs(&mut held),
            Needed::Build {
                commit: first.clone()
            }
        );

        starts(&mut held, &first);
        assert_eq!(needs(&mut held), Needed::Nothing, "one runs already");
        commits(main, "code.rs", "other code");
        let Needed::PutOff { why } = needs(&mut held) else {
            panic!("other code waits for the build under way to end");
        };
        assert!(why.contains(&first[..12]), "{why}");
        git(main, &["reset", "-q", "--hard", &first]).unwrap();
        held.fails("it does not compile", jiff::Timestamp::UNIX_EPOCH)
            .unwrap();
        assert_eq!(needs(&mut held), Needed::Nothing);
        commits(main, "notes.txt", "no code");
        assert_eq!(needs(&mut held), Needed::Nothing, "the code is the same");
        let mended = commits(main, "code.rs", "mended");
        assert_eq!(
            needs(&mut held),
            Needed::Build {
                commit: mended.clone()
            }
        );

        starts(&mut held, &mended);
        let release = release_in(&install, main);
        std::fs::create_dir_all(release.parent().unwrap()).unwrap();
        std::fs::write(&release, "a build").unwrap();
        held.record.placed = Some(Placed {
            stamp: Stamp::of(&release).unwrap(),
            path: release,
            build: String::from("a digest"),
            commit: mended,
        });
        held.moves(Event::Answered, "a test").unwrap();
        assert_eq!(needs(&mut held), Needed::Nothing);
        std::fs::write(main.join("code.rs"), "half written").unwrap();
        assert!(
            matches!(needs(&mut held), Needed::Nothing),
            "what is committed is built already"
        );
        let newer = commits(main, "code.rs", "newer");
        std::fs::write(main.join("code.rs"), "half written again").unwrap();
        let Needed::PutOff { why } = needs(&mut held) else {
            panic!("an uncommitted edit puts the build off");
        };
        assert!(why.contains("uncommitted edits, such as code.rs"), "{why}");
        git(main, &["checkout", "-q", "code.rs"]).unwrap();
        assert_eq!(needs(&mut held), Needed::Build { commit: newer });
    }
}
