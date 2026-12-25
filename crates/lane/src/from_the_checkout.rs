use std::fmt::Display;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use crate::git::Git;
use crate::ignored_files::removed;
use crate::keyed::held_by_its_source;
use crate::{DEFAULT_GIT_LIMIT, PrepareTree};

const GIT: Git<'static> = Git::limited_to(DEFAULT_GIT_LIMIT);
const OWNER_MAY_CHANGE_IT: u32 = 0o700;

#[derive(Clone, Copy, PartialEq, Eq)]
enum As {
    Link,
    Copy,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IfMissing {
    Refuse,
    LeaveOut,
}

impl PrepareTree<'_> {
    pub fn link(&self, paths: &[&str]) -> Result<(), String> {
        self.bring_all(paths, As::Link, IfMissing::Refuse)
    }

    pub fn link_if_there(&self, paths: &[&str]) -> Result<(), String> {
        self.bring_all(paths, As::Link, IfMissing::LeaveOut)
    }

    pub fn copy(&self, paths: &[&str]) -> Result<(), String> {
        self.bring_all(paths, As::Copy, IfMissing::Refuse)
    }

    pub fn copy_if_there(&self, paths: &[&str]) -> Result<(), String> {
        self.bring_all(paths, As::Copy, IfMissing::LeaveOut)
    }

    fn bring_all(&self, paths: &[&str], how: As, if_missing: IfMissing) -> Result<(), String> {
        let checkout = std::path::absolute(self.checkout).map_err(cannot("find", self.checkout))?;
        let real_tree = self
            .tree
            .canonicalize()
            .map_err(cannot("find", self.tree))?;
        if checkout.canonicalize().map_err(cannot("find", &checkout))? == real_tree {
            return Err(format!(
                "{} is the main checkout itself, and nothing is brought into that",
                self.tree.display()
            ));
        }
        let fenced_holds = if self.tree.join(".git").symlink_metadata().is_ok() {
            None
        } else {
            Some(held_by_its_source(self.tree).map_err(|error| {
                format!(
                    "{} is neither the top of a git work tree nor a tree wf made for a fenced check or build ({error}), so what git tracks there cannot be told",
                    self.tree.display()
                )
            })?)
        };
        let how = if fenced_holds.is_some() {
            As::Copy
        } else {
            how
        };
        for path in paths {
            let bringing = Bringing {
                checkout: &checkout,
                tree: self.tree,
                real_tree: &real_tree,
                named: plain(path)?,
                how,
                fenced_holds: fenced_holds.as_deref(),
            };
            bringing.bring(if_missing)?;
        }
        Ok(())
    }
}

struct Bringing<'a> {
    checkout: &'a Path,
    tree: &'a Path,
    real_tree: &'a Path,
    named: PathBuf,
    how: As,
    fenced_holds: Option<&'a [PathBuf]>,
}

impl Bringing<'_> {
    fn bring(&self, if_missing: IfMissing) -> Result<(), String> {
        let named = self.named.display();
        self.refuse_below_a_link()?;
        self.refuse_the_trees_own()?;
        let source = self.checkout.join(&self.named);
        match source.metadata() {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return match if_missing {
                    IfMissing::LeaveOut => Ok(()),
                    IfMissing::Refuse => Err(format!(
                        "{named} is missing from the main checkout: create {}, or have the factory call it optional with link_if_there or copy_if_there",
                        source.display()
                    )),
                };
            }
            Err(error) => return Err(cannot("read", &source)(error)),
        }
        self.refuse_over_work()?;
        let made = self.tree.join(&self.named);
        removed(&made).map_err(cannot("replace", &made))?;
        if let Some(parent) = made.parent() {
            std::fs::create_dir_all(parent).map_err(cannot("create", parent))?;
        }
        for path in self.ignored_parts()? {
            match self.how {
                As::Link => {
                    let (source, made) = (self.checkout.join(&path), self.tree.join(&path));
                    std::os::unix::fs::symlink(source, &made).map_err(cannot("link", &made))?;
                }
                As::Copy => self.copy(&path, &mut Vec::new())?,
            }
        }
        Ok(())
    }

    fn refuse_the_trees_own(&self) -> Result<(), String> {
        let named = self.named.display();
        if let Some(holds) = self.fenced_holds {
            let own = holds.iter().find(|path| path.starts_with(&self.named));
            return own.map_or(Ok(()), |own| {
                Err(format!(
                    "{} is a file of the project itself or of a build this check uses, so {named} cannot be brought in from the main checkout to a fenced check or build. Name only paths that git ignores and no build keeps",
                    own.display()
                ))
            });
        }
        self.first_listed(&["--cached"])?.map_or(Ok(()), |tracked| {
            Err(format!(
                "git tracks {tracked}, so {named} cannot be brought in from the main checkout: the work tree has its own. Name only paths that git ignores"
            ))
        })
    }

    fn refuse_over_work(&self) -> Result<(), String> {
        if self.fenced_holds.is_some() {
            return Ok(());
        }
        self.first_listed(&["--others", "--exclude-standard"])?
            .map_or(Ok(()), |own| {
                Err(format!(
                    "the work tree already has {own}, which git does not ignore, so {} is not put in its place",
                    self.named.display()
                ))
            })
    }

    fn refuse_below_a_link(&self) -> Result<(), String> {
        let link = self
            .named
            .ancestors()
            .skip(1)
            .find(|above| self.tree.join(above).is_symlink() && !above.as_os_str().is_empty());
        link.map_or(Ok(()), |link| {
            Err(format!(
                "{} in the work tree is a symbolic link, so {} would be written outside the tree: name one of the two",
                link.display(),
                self.named.display()
            ))
        })
    }

    fn first_listed(&self, which: &[&str]) -> Result<Option<String>, String> {
        let named = self.named.to_string_lossy();
        let mut args = vec!["--literal-pathspecs", "ls-files", "-z"];
        args.extend(which);
        args.extend(["--", &named]);
        let listed = GIT.bytes(self.tree, &args, None).map_err(said)?;
        Ok(listed
            .split(|byte| *byte == 0)
            .find(|name| !name.is_empty())
            .map(|name| String::from_utf8_lossy(name).into_owned()))
    }

    fn ignored_parts(&self) -> Result<Vec<PathBuf>, String> {
        if self.fenced_holds.is_some() {
            return Ok(vec![self.named.clone()]);
        }
        let mut parts = Vec::new();
        let mut asked = vec![self.named.clone()];
        while !asked.is_empty() {
            if self.how == As::Copy {
                for folder in asked.iter().filter(|path| self.is_folder(path)) {
                    self.make_folder(folder)?;
                }
            }
            let ignored = GIT.ignored(self.tree, &asked).map_err(said)?;
            let mut inside = Vec::new();
            for path in asked {
                if ignored.contains(&path) {
                    parts.push(path);
                } else if self.is_folder(&path) {
                    self.make_folder(&path)?;
                    inside.extend(self.entries(&path)?);
                } else {
                    return Err(format!(
                        "git does not ignore {} in the work tree, so it would enter the unit's commits: add it to .gitignore, or name only ignored paths",
                        path.display()
                    ));
                }
            }
            asked = inside;
        }
        Ok(parts)
    }

    fn is_folder(&self, path: &Path) -> bool {
        (self.how == As::Link || self.link_that_stays_inside(path).is_none())
            && self.checkout.join(path).is_dir()
    }

    fn entries(&self, folder: &Path) -> Result<Vec<PathBuf>, String> {
        let source = self.checkout.join(folder);
        std::fs::read_dir(&source)
            .and_then(|entries| {
                entries
                    .map(|entry| entry.map(|entry| folder.join(entry.file_name())))
                    .collect()
            })
            .map_err(cannot("read", &source))
    }

    fn make_folder(&self, folder: &Path) -> Result<(), String> {
        let made = self.tree.join(folder);
        std::fs::create_dir_all(&made).map_err(cannot("create", &made))
    }

    fn link_that_stays_inside(&self, path: &Path) -> Option<PathBuf> {
        let target = std::fs::read_link(self.checkout.join(path)).ok()?;
        if path == self.named {
            return None;
        }
        let folders_above = path
            .ancestors()
            .skip(1)
            .take_while(|above| *above != self.named && !self.is_followed_link(above))
            .count();
        let climbs = target
            .components()
            .take_while(|part| *part == Component::ParentDir)
            .count();
        let then_only_descends = target
            .components()
            .skip(climbs)
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
        (climbs <= folders_above && then_only_descends).then_some(target)
    }

    fn is_followed_link(&self, folder: &Path) -> bool {
        self.checkout.join(folder).is_symlink()
    }

    fn copy(&self, path: &Path, inside: &mut Vec<PathBuf>) -> Result<(), String> {
        let (source, made) = (self.checkout.join(path), self.tree.join(path));
        if let Some(target) = self.link_that_stays_inside(path) {
            return std::os::unix::fs::symlink(target, &made).map_err(cannot("link", &made));
        }
        let found = source.metadata().map_err(cannot("copy", &source))?;
        if found.is_file() {
            return std::fs::copy(&source, &made)
                .map(|_| ())
                .map_err(cannot("copy", &source));
        }
        if !found.is_dir() {
            return Err(format!(
                "{} is neither a file nor a folder, so it cannot be copied",
                source.display()
            ));
        }
        let real = source.canonicalize().map_err(cannot("read", &source))?;
        if self.real_tree.starts_with(&real) || inside.contains(&real) {
            return Err(format!(
                "{} leads back to a folder that holds it or the work tree, so a copy of it would have no end",
                source.display()
            ));
        }
        self.make_folder(path)?;
        inside.push(real);
        for entry in self.entries(path)? {
            self.copy(&entry, inside)?;
        }
        inside.pop();
        let mode = found.permissions().mode() | OWNER_MAY_CHANGE_IT;
        std::fs::set_permissions(&made, std::fs::Permissions::from_mode(mode))
            .map_err(cannot("set the permissions of", &made))
    }
}

fn plain(path: &str) -> Result<PathBuf, String> {
    let parts: Vec<Component<'_>> = Path::new(path).components().collect();
    let is_plain = |part: &Component<'_>| matches!(part, Component::Normal(name) if !name.eq_ignore_ascii_case(".git"));
    if parts.is_empty() || !parts.iter().all(is_plain) {
        return Err(format!(
            "{path:?} cannot be brought in: name a path from the top of the main checkout, with no .., . or .git in it"
        ));
    }
    Ok(parts.iter().collect())
}

fn cannot<E: Display>(what: &str, path: &Path) -> impl FnOnce(E) -> String {
    move |error| format!("cannot {what} {}: {error}", path.display())
}

fn said(error: impl Display) -> String {
    error.to_string()
}
