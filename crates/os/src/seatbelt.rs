use std::collections::BTreeSet;
use std::io::Result as IoResult;
use std::path::{Component, Path, PathBuf};

use crate::Sandbox;

const MOST_LINKS_ON_A_WAY: usize = 64;

const SEEN_BY_EVERY_FENCED_JOB: &str = r#"(version 1)
(deny default)
(deny network*)
(allow process-fork)
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))
(allow sysctl-read)
(allow mach-lookup (global-name "com.apple.system.opendirectoryd.libinfo"))
(allow file-read* file-map-executable process-exec* (subpath "/"))
(allow file-write-data (literal "/dev/null") (literal "/dev/zero") (subpath "/dev/fd"))
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RealSandbox {
    hidden: BTreeSet<PathBuf>,
    read_only: BTreeSet<PathBuf>,
    writable: BTreeSet<PathBuf>,
    hidden_links: BTreeSet<PathBuf>,
    output: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OwnPlaces {
    pub(crate) temporary: PathBuf,
    pub(crate) output: PathBuf,
}

impl RealSandbox {
    pub(crate) fn of(sandbox: &Sandbox) -> Result<RealSandbox, String> {
        let real = |paths: &[PathBuf]| -> Result<BTreeSet<PathBuf>, String> {
            paths.iter().map(|path| real_path(path)).collect()
        };
        let hidden = real(&sandbox.hidden)?;
        let mut hidden_links = BTreeSet::new();
        for seen in sandbox.read_only.iter().chain(&sandbox.writable) {
            hidden_links.extend(real_links_on_the_way_to(seen)?);
        }
        hidden_links.retain(|link| hidden.iter().any(|hidden| link.starts_with(hidden)));
        Ok(RealSandbox {
            hidden,
            hidden_links,
            read_only: real(&sandbox.read_only)?,
            writable: real(&sandbox.writable)?,
            output: None,
        })
    }

    pub(crate) fn of_a_job(mut self, own: OwnPlaces) -> RealSandbox {
        self.writable.insert(own.temporary);
        self.output = Some(own.output);
        self
    }

    pub(crate) fn profile(&self) -> Result<String, String> {
        self.refuse_a_closed_path_in_an_open_one()?;
        let mut profile = String::from(SEEN_BY_EVERY_FENCED_JOB);
        let mut rule = |rule: &str, kind: &str, path: &Path| {
            in_a_profile(path)
                .map(|path| profile.push_str(&format!("({rule} ({kind} \"{path}\"))\n")))
        };
        for path in &self.hidden {
            rule(
                "deny file-read* file-map-executable process-exec* file-write*",
                "subpath",
                path,
            )?;
        }
        for path in &self.read_only {
            rule(
                "allow file-read* file-map-executable process-exec*",
                "subpath",
                path,
            )?;
        }
        for path in &self.writable {
            rule(
                "allow file-read* file-map-executable process-exec* file-write*",
                "subpath",
                path,
            )?;
            rule("deny file-write-unlink", "literal", path)?;
        }
        let output = self.output.as_deref();
        for path in self
            .hidden_folders_above_what_is_seen()
            .into_iter()
            .chain(self.hidden_links.iter().map(PathBuf::as_path))
            .chain(output)
        {
            rule("allow file-read-metadata", "literal", path)?;
        }
        Ok(profile)
    }

    fn refuse_a_closed_path_in_an_open_one(&self) -> Result<(), String> {
        let in_writable = self.hidden.iter().chain(&self.read_only);
        let in_writable = in_writable.map(|closed| (closed, &self.writable));
        let in_read_only = self.hidden.iter().map(|closed| (closed, &self.read_only));
        for (closed, open) in in_writable.chain(in_read_only) {
            if let Some(open) = open.iter().find(|open| closed.starts_with(open)) {
                return Err(format!(
                    "{} is to stay closed and lies in {}, which the fence opens: name folders apart from each other",
                    closed.display(),
                    open.display()
                ));
            }
        }
        Ok(())
    }

    fn hidden_folders_above_what_is_seen(&self) -> BTreeSet<&Path> {
        self.read_only
            .iter()
            .chain(&self.writable)
            .chain(&self.hidden_links)
            .flat_map(|seen| seen.ancestors().skip(1))
            .filter(|above| self.hidden.iter().any(|hidden| above.starts_with(hidden)))
            .collect()
    }
}

pub fn sandbox_profile(sandbox: &Sandbox) -> Result<String, String> {
    RealSandbox::of(sandbox)?.profile()
}

fn in_a_profile(path: &Path) -> Result<&str, String> {
    path.to_str()
        .filter(|shown| {
            path.is_absolute()
                && !shown
                    .chars()
                    .any(|letter| matches!(letter, '"' | '\\') || letter.is_control())
        })
        .ok_or_else(|| {
            format!(
                "{} is not a path wf writes in a sandbox profile: it must be absolute UTF-8, with no quote, backslash or control character",
                path.display()
            )
        })
}

pub(crate) fn real_path(path: &Path) -> Result<PathBuf, String> {
    in_a_profile(path)?;
    as_the_kernel_names_it(path).map_err(|error| cannot_resolve(path, &error))
}

fn cannot_resolve(path: &Path, error: &std::io::Error) -> String {
    format!(
        "cannot resolve {}, and a sandbox rule for a path that is not the real one is accepted and does nothing: {error}",
        path.display()
    )
}

fn real_links_on_the_way_to(path: &Path) -> Result<Vec<PathBuf>, String> {
    let named = |component: Component<'_>| component.as_os_str().to_owned();
    let mut links = Vec::new();
    let mut at = PathBuf::new();
    let mut left: Vec<_> = path.components().rev().map(named).collect();
    while let Some(name) = left.pop() {
        if name == ".." {
            at.pop();
            continue;
        }
        let next = at.join(&name);
        let found = next
            .symlink_metadata()
            .map_err(|error| cannot_resolve(path, &error))?;
        if !found.is_symlink() {
            at = next;
            continue;
        }
        if links.len() == MOST_LINKS_ON_A_WAY {
            return Err(format!(
                "cannot resolve {}: more than {MOST_LINKS_ON_A_WAY} links lie on the way to it",
                path.display()
            ));
        }
        let target = next
            .read_link()
            .map_err(|error| cannot_resolve(path, &error))?;
        left.extend(target.components().rev().map(named));
        links.push(
            link_as_the_kernel_names_it(&next).map_err(|error| cannot_resolve(path, &error))?,
        );
    }
    Ok(links)
}

#[cfg(target_os = "macos")]
fn as_the_kernel_names_it(path: &Path) -> IoResult<PathBuf> {
    name_of_what_opens(path, rustix::fs::OFlags::NONBLOCK)
}

#[cfg(target_os = "macos")]
fn link_as_the_kernel_names_it(link: &Path) -> IoResult<PathBuf> {
    name_of_what_opens(link, rustix::fs::OFlags::SYMLINK)
}

#[cfg(target_os = "macos")]
fn name_of_what_opens(path: &Path, how: rustix::fs::OFlags) -> IoResult<PathBuf> {
    use std::os::unix::ffi::OsStringExt;

    use rustix::fs::{Mode, OFlags, getpath, open};

    let flags = OFlags::RDONLY | OFlags::CLOEXEC | how;
    let name = getpath(open(path, flags, Mode::empty())?)?;
    Ok(PathBuf::from(std::ffi::OsString::from_vec(
        name.into_bytes(),
    )))
}

#[cfg(not(target_os = "macos"))]
fn as_the_kernel_names_it(path: &Path) -> IoResult<PathBuf> {
    path.canonicalize()
}

#[cfg(not(target_os = "macos"))]
fn link_as_the_kernel_names_it(link: &Path) -> IoResult<PathBuf> {
    let folder = link.parent().unwrap_or(link).canonicalize()?;
    Ok(folder.join(link.file_name().unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};

    use super::{
        OwnPlaces, RealSandbox, SEEN_BY_EVERY_FENCED_JOB, as_the_kernel_names_it, sandbox_profile,
    };
    use crate::Sandbox;

    fn world() -> (tempfile::TempDir, PathBuf) {
        let held = tempfile::tempdir().unwrap();
        let at = as_the_kernel_names_it(held.path()).unwrap();
        for folder in ["real/home/a tool", "real/home/state/tree", "real/kept"] {
            std::fs::create_dir_all(at.join(folder)).unwrap();
        }
        symlink(at.join("real"), at.join("linked")).unwrap();
        (held, at)
    }

    fn sandbox_in(at: &Path) -> Sandbox {
        Sandbox {
            hidden: vec![at.join("home"), at.join("home/state")],
            writable: vec![at.join("home/state/tree"), at.join("kept")],
            read_only: vec![at.join("home/a tool")],
        }
    }

    #[test]
    fn a_profile_denies_by_default_and_names_each_path_by_where_its_links_lead() {
        let (_held, at) = world();
        let real = at.join("real");
        let real = real.to_str().unwrap();
        let wanted = format!(
            r#"(version 1)
(deny default)
(deny network*)
(allow process-fork)
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))
(allow sysctl-read)
(allow mach-lookup (global-name "com.apple.system.opendirectoryd.libinfo"))
(allow file-read* file-map-executable process-exec* (subpath "/"))
(allow file-write-data (literal "/dev/null") (literal "/dev/zero") (subpath "/dev/fd"))
(deny file-read* file-map-executable process-exec* file-write* (subpath "{real}/home"))
(deny file-read* file-map-executable process-exec* file-write* (subpath "{real}/home/state"))
(allow file-read* file-map-executable process-exec* (subpath "{real}/home/a tool"))
(allow file-read* file-map-executable process-exec* file-write* (subpath "{real}/home/state/tree"))
(deny file-write-unlink (literal "{real}/home/state/tree"))
(allow file-read* file-map-executable process-exec* file-write* (subpath "{real}/kept"))
(deny file-write-unlink (literal "{real}/kept"))
(allow file-read-metadata (literal "{real}/home"))
(allow file-read-metadata (literal "{real}/home/state"))
"#
        );
        for given in ["real", "linked"] {
            let profile = sandbox_profile(&sandbox_in(&at.join(given))).unwrap();
            assert_eq!(profile, wanted, "given through {given}");
        }
    }

    #[test]
    fn a_link_in_a_hidden_folder_on_the_way_to_what_is_seen_may_be_followed_and_no_more() {
        let (_held, at) = world();
        let home = at.join("real/home");
        for folder in ["real/dotfiles", "real/home/links", "real/volume/cargo/bin"] {
            std::fs::create_dir_all(at.join(folder)).unwrap();
        }
        std::fs::write(at.join("real/dotfiles/gitconfig"), "").unwrap();
        for (target, link) in [
            ("../dotfiles/gitconfig", ".gitconfig"),
            ("links/cargo", ".cargo"),
            ("../../volume/cargo", "links/cargo"),
            ("state", "to state"),
            ("../dotfiles", "not on the way"),
        ] {
            symlink(target, home.join(link)).unwrap();
        }
        let sandbox = Sandbox {
            hidden: vec![at.join("linked/home")],
            writable: vec![at.join("linked/home/to state/tree")],
            read_only: vec![
                at.join("linked/home/.gitconfig"),
                at.join("linked/home/.cargo/bin"),
            ],
        };
        let real = at.join("real");
        let real = real.to_str().unwrap();
        let wanted = format!(
            r#"{SEEN_BY_EVERY_FENCED_JOB}(deny file-read* file-map-executable process-exec* file-write* (subpath "{real}/home"))
(allow file-read* file-map-executable process-exec* (subpath "{real}/dotfiles/gitconfig"))
(allow file-read* file-map-executable process-exec* (subpath "{real}/volume/cargo/bin"))
(allow file-read* file-map-executable process-exec* file-write* (subpath "{real}/home/state/tree"))
(deny file-write-unlink (literal "{real}/home/state/tree"))
(allow file-read-metadata (literal "{real}/home"))
(allow file-read-metadata (literal "{real}/home/links"))
(allow file-read-metadata (literal "{real}/home/state"))
(allow file-read-metadata (literal "{real}/home/.cargo"))
(allow file-read-metadata (literal "{real}/home/.gitconfig"))
(allow file-read-metadata (literal "{real}/home/links/cargo"))
(allow file-read-metadata (literal "{real}/home/to state"))
"#
        );
        assert_eq!(sandbox_profile(&sandbox).unwrap(), wanted);
    }

    #[test]
    fn a_path_a_profile_cannot_hold_is_refused_by_name_also_where_a_link_leads_to_it() {
        let (_held, at) = world();
        for (number, name) in ["a\"quote", "a\\backslash", "a\nline"].iter().enumerate() {
            let there = at.join(name);
            std::fs::create_dir(&there).unwrap();
            let link = at.join(format!("link-{number}"));
            symlink(&there, &link).unwrap();
            let hides = |path: &Path| Sandbox {
                hidden: vec![path.to_owned()],
                writable: Vec::new(),
                read_only: Vec::new(),
            };
            for path in [&there, &link] {
                let why = sandbox_profile(&hides(path)).unwrap_err();
                assert!(why.contains("no quote, backslash"), "{why}");
                assert!(why.contains(name), "{why}");
            }
        }
    }

    #[test]
    fn a_path_that_cannot_be_resolved_is_refused_wherever_it_is_named() {
        let (_held, at) = world();
        let gone = vec![at.join("gone")];
        let real = sandbox_in(&at.join("real"));
        for sandbox in [
            Sandbox {
                hidden: gone.clone(),
                ..real.clone()
            },
            Sandbox {
                writable: gone.clone(),
                ..real.clone()
            },
            Sandbox {
                read_only: gone,
                ..real
            },
        ] {
            let why = sandbox_profile(&sandbox).unwrap_err();
            assert!(why.contains("cannot resolve"), "{why}");
            assert!(why.contains("gone"), "{why}");
        }
        let relative = Sandbox {
            hidden: vec![PathBuf::from("src")],
            writable: Vec::new(),
            read_only: Vec::new(),
        };
        let why = sandbox_profile(&relative).unwrap_err();
        assert!(why.contains("must be absolute"), "{why}");
    }

    #[test]
    fn a_closed_path_inside_one_the_fence_opens_is_refused_whichever_link_named_it() {
        let (_held, at) = world();
        let (home, tree) = (
            at.join("linked/home"),
            at.join("real/home/state/tree/inside"),
        );
        std::fs::create_dir(&tree).unwrap();
        for (hidden, read_only, writable) in [
            (Some(&tree), None, Some(&home)),
            (None, Some(&tree), Some(&home)),
            (Some(&tree), Some(&home), None),
            (Some(&home), None, Some(&home)),
        ] {
            let paths = |path: Option<&PathBuf>| path.cloned().into_iter().collect();
            let sandbox = Sandbox {
                hidden: paths(hidden),
                read_only: paths(read_only),
                writable: paths(writable),
            };
            let why = sandbox_profile(&sandbox).unwrap_err();
            assert!(why.contains("is to stay closed"), "{why}");
        }
    }

    #[test]
    fn a_job_writes_in_its_temporary_folder_and_may_only_ask_what_its_output_file_is() {
        let (_held, at) = world();
        let sandbox = sandbox_in(&at.join("real"));
        let profile = RealSandbox::of(&sandbox)
            .unwrap()
            .of_a_job(OwnPlaces {
                temporary: at.join("made-later/tmp"),
                output: at.join("made-later/7.out"),
            })
            .profile()
            .unwrap();
        let without = sandbox_profile(&sandbox).unwrap();
        let added: Vec<&str> = profile
            .lines()
            .filter(|rule| !without.contains(rule))
            .collect();
        let at = at.display();
        assert_eq!(
            added,
            [
                format!(
                    "(allow file-read* file-map-executable process-exec* file-write* (subpath \"{at}/made-later/tmp\"))"
                ),
                format!("(deny file-write-unlink (literal \"{at}/made-later/tmp\"))"),
                format!("(allow file-read-metadata (literal \"{at}/made-later/7.out\"))"),
            ]
        );
    }
}
