use std::ffi::{OsStr, OsString};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

const LINKS_FOLLOWED: u8 = 40;
const ABOVE: &str = "..";
const IN_EVERY_CHECKOUT: &str = ".git";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LetterCase {
    Matters,
    DoesNotMatter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LastLink {
    Followed,
    Kept,
}

pub fn where_it_is_or_would_be(path: &Path) -> PathBuf {
    LetterCase::around(path).resolved(path, LastLink::Followed)
}

pub fn where_it_is_even_if_a_link(path: &Path) -> PathBuf {
    LetterCase::around(path).resolved(path, LastLink::Kept)
}

pub fn place_in(checkout: &Path, path: &Path) -> Option<PathBuf> {
    LetterCase::around(checkout).place_in(checkout, path)
}

pub fn has_checkout(folder: &Path) -> bool {
    try_has_checkout(folder).unwrap_or(false)
}

pub fn try_has_checkout(folder: &Path) -> std::io::Result<bool> {
    let git = folder.join(IN_EVERY_CHECKOUT);
    match git.metadata() {
        Ok(entry) if entry.is_dir() => Ok(!git
            .read_dir()
            .is_ok_and(|mut entries| entries.next().is_none())),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn is_same_folder(one: &Path, other: &Path) -> bool {
    place_in(one, other).is_some_and(|place| place.as_os_str().is_empty())
}

impl LetterCase {
    pub fn around(path: &Path) -> LetterCase {
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let of_a_checkout = path.ancestors().map(|above| above.join(IN_EVERY_CHECKOUT));
        let is_found_either_way =
            of_a_checkout
                .chain(path.ancestors().map(Path::to_path_buf))
                .find_map(|there| {
                    let known = there.symlink_metadata().ok()?;
                    let otherwise = in_the_other_case(there.file_name()?)?;
                    let found = there.with_file_name(otherwise).symlink_metadata();
                    Some(found.is_ok_and(|found| {
                        (found.dev(), found.ino()) == (known.dev(), known.ino())
                    }))
                });
        match is_found_either_way {
            Some(true) => LetterCase::DoesNotMatter,
            Some(false) | None => LetterCase::Matters,
        }
    }

    pub fn place_in(self, checkout: &Path, path: &Path) -> Option<PathBuf> {
        let top = self.resolved(checkout, LastLink::Followed);
        let real = self.resolved(path, LastLink::Followed);
        self.below(&top, &real).map(Path::to_path_buf)
    }

    pub fn below<'p>(self, folder: &Path, path: &'p Path) -> Option<&'p Path> {
        let mut parts = path.components();
        for wanted in folder.components() {
            if !self.is_one_name(parts.next()?.as_os_str(), wanted.as_os_str()) {
                return None;
            }
        }
        Some(parts.as_path())
    }

    pub fn as_compared(self, path: &Path) -> PathBuf {
        match (self, path.to_str()) {
            (LetterCase::DoesNotMatter, Some(text)) => PathBuf::from(text.to_lowercase()),
            _ => path.to_path_buf(),
        }
    }

    fn resolved(self, path: &Path, last_link: LastLink) -> PathBuf {
        let Ok(path) = std::path::absolute(path) else {
            return path.to_path_buf();
        };
        if (self, last_link) == (LetterCase::Matters, LastLink::Followed)
            && let Ok(real) = path.canonicalize()
        {
            return real;
        }
        let mut real = PathBuf::from("/");
        let mut ahead = names_last_first(&path);
        let mut links_left = LINKS_FOLLOWED;
        while let Some(name) = ahead.pop() {
            if name == ABOVE {
                real.pop();
                continue;
            }
            let there = real.join(self.name_there(&real, name));
            let is_kept = ahead.is_empty() && last_link == LastLink::Kept;
            match there.read_link() {
                Ok(target) if links_left > 0 && !is_kept => {
                    links_left -= 1;
                    if target.is_absolute() {
                        real = PathBuf::from("/");
                    }
                    ahead.extend(names_last_first(&target));
                }
                _ => real = there,
            }
        }
        real
    }

    fn name_there(self, folder: &Path, name: OsString) -> OsString {
        if self == LetterCase::Matters {
            return name;
        }
        let entries = folder.read_dir().into_iter().flatten().flatten();
        let alike: Vec<OsString> = entries
            .map(|entry| entry.file_name())
            .filter(|entry| self.is_one_name(entry, &name))
            .collect();
        if alike.contains(&name) {
            return name;
        }
        alike.into_iter().min().unwrap_or(name)
    }

    fn is_one_name(self, one: &OsStr, other: &OsStr) -> bool {
        let lowercase = |name: &OsStr| name.to_str().map(str::to_lowercase);
        one == other
            || (self == LetterCase::DoesNotMatter
                && lowercase(one).is_some_and(|one| Some(one) == lowercase(other)))
    }
}

fn names_last_first(path: &Path) -> Vec<OsString> {
    path.components()
        .rev()
        .filter(|part| matches!(part, Component::Normal(_) | Component::ParentDir))
        .map(|part| part.as_os_str().to_owned())
        .collect()
}

fn in_the_other_case(name: &OsStr) -> Option<String> {
    let name = name.to_str()?;
    let otherwise: String = name
        .chars()
        .map(|letter| match letter {
            'a'..='z' => letter.to_ascii_uppercase(),
            _ => letter.to_ascii_lowercase(),
        })
        .collect();
    (otherwise != name).then_some(otherwise)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    struct World {
        _held: tempfile::TempDir,
        at: PathBuf,
    }

    impl World {
        fn new() -> World {
            let held = tempfile::tempdir().unwrap();
            let at = held.path().canonicalize().unwrap();
            for folder in ["checkout/.git", "checkout/docs", "elsewhere"] {
                std::fs::create_dir_all(at.join(folder)).unwrap();
            }
            symlink(at.join("elsewhere"), at.join("checkout/out")).unwrap();
            symlink("../checkout/docs", at.join("elsewhere/in")).unwrap();
            symlink("checkout", at.join("linked")).unwrap();
            symlink("docs/made-later.md", at.join("checkout/later.md")).unwrap();
            World { _held: held, at }
        }

        fn place(&self, case: LetterCase, path: &str) -> Option<PathBuf> {
            case.place_in(&self.at.join("checkout"), &self.at.join(path))
        }
    }

    #[test]
    fn a_new_file_takes_the_spelling_of_the_folder_that_is_there_only_if_case_does_not_matter() {
        let world = World::new();
        for (case, path, place) in [
            (
                LetterCase::DoesNotMatter,
                "checkout/Docs/new.md",
                "docs/new.md",
            ),
            (LetterCase::Matters, "checkout/Docs/new.md", "Docs/new.md"),
            (
                LetterCase::DoesNotMatter,
                "CHECKOUT/Docs/New.md",
                "docs/New.md",
            ),
            (
                LetterCase::DoesNotMatter,
                "checkout/Other/New.md",
                "Other/New.md",
            ),
        ] {
            let found = world.place(case, path);
            assert_eq!(found.as_deref(), Some(Path::new(place)), "{case:?} {path}");
        }
        assert_eq!(world.place(LetterCase::Matters, "CHECKOUT/docs/a"), None);
    }

    #[test]
    fn a_new_file_is_where_the_links_and_dots_above_it_lead() {
        let world = World::new();
        for case in [LetterCase::Matters, LetterCase::DoesNotMatter] {
            for (path, place) in [
                ("checkout/out/new.md", None),
                ("checkout/out/deeper/new.md", None),
                ("elsewhere/in/new.md", Some("docs/new.md")),
                ("linked/docs/new.md", Some("docs/new.md")),
                ("checkout/later.md", Some("docs/made-later.md")),
                ("checkout/./gone/../docs/new.md", Some("docs/new.md")),
                ("checkout/gone/../../elsewhere/new.md", None),
                ("elsewhere/in/../new.md", Some("new.md")),
                ("checkout-more/new.md", None),
                ("checkout", Some("")),
            ] {
                let found = world.place(case, path);
                assert_eq!(found.as_deref(), place.map(Path::new), "{case:?} {path}");
            }
        }
    }

    #[test]
    fn a_link_itself_is_told_from_what_it_leads_to() {
        let world = World::new();
        let link = world.at.join("linked/later.md");
        assert_eq!(
            where_it_is_even_if_a_link(&link),
            world.at.join("checkout/later.md")
        );
        assert_eq!(
            where_it_is_or_would_be(&link),
            world.at.join("checkout/docs/made-later.md")
        );
    }

    #[test]
    fn names_are_compared_in_lowercase_only_if_case_does_not_matter() {
        let named = Path::new("/Home/.Claude");
        for (case, compared) in [
            (LetterCase::Matters, "/Home/.Claude"),
            (LetterCase::DoesNotMatter, "/home/.claude"),
        ] {
            assert_eq!(case.as_compared(named), Path::new(compared));
        }
    }

    #[test]
    fn links_that_lead_to_each_other_end() {
        let world = World::new();
        symlink("two", world.at.join("one")).unwrap();
        symlink("one", world.at.join("two")).unwrap();
        let found = where_it_is_or_would_be(&world.at.join("one/new.md"));
        assert!(found.starts_with(&world.at), "{found:?}");
    }

    #[test]
    fn a_folder_is_the_same_through_a_link_and_not_the_same_as_one_inside_it() {
        let world = World::new();
        let at = |path: &str| world.at.join(path);
        assert!(is_same_folder(&at("checkout"), &at("linked")));
        assert!(is_same_folder(&at("gone"), &at("gone")));
        assert!(!is_same_folder(&at("checkout"), &at("checkout/docs")));
        assert!(!is_same_folder(&at("checkout/docs"), &at("checkout")));
    }

    #[test]
    fn whether_case_matters_is_what_the_file_system_does() {
        let world = World::new();
        let checkout = world.at.join("checkout");
        std::fs::write(checkout.join("small"), "").unwrap();
        let expected = if checkout.join("SMALL").exists() {
            LetterCase::DoesNotMatter
        } else {
            LetterCase::Matters
        };
        assert_eq!(LetterCase::around(&checkout), expected);
        assert_eq!(LetterCase::around(&checkout.join("Gone/new.md")), expected);
        assert_eq!(LetterCase::around(&world.at.join("elsewhere")), expected);
    }

    #[test]
    fn a_checkout_whose_git_entry_opens_in_either_case_is_one_where_case_does_not_matter() {
        let world = World::new();
        let checkout = world.at.join("elsewhere");
        std::fs::write(checkout.join(".git"), "gitdir: ../store").unwrap();
        if !checkout.join(".GIT").exists() {
            std::fs::hard_link(checkout.join(".git"), checkout.join(".GIT")).unwrap();
        }
        std::fs::create_dir(checkout.join("docs")).unwrap();
        assert_eq!(
            place_in(&checkout, &checkout.join("Docs/new.md")),
            Some(PathBuf::from("docs/new.md"))
        );
    }
}
