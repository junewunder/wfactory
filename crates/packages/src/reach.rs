use std::collections::{BTreeMap, BTreeSet};

use crate::{Files, Package, Workspace, directory_of, lies_in};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BothEnds {
    before: Vec<Package>,
    after: Vec<Package>,
    after_is_known: bool,
    unread: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reached<'a> {
    pub package: &'a Package,
    pub by: Vec<String>,
}

impl BothEnds {
    pub fn read(workspace: Workspace, before: Files<'_>, after: Files<'_>) -> BothEnds {
        let read_before = match before.hold(workspace.manifest()) {
            true => workspace.packages(before),
            false => Ok(Vec::new()),
        };
        match (read_before, workspace.packages(after)) {
            (Ok(before), Ok(after)) => BothEnds {
                before,
                after,
                after_is_known: true,
                unread: None,
            },
            (Err(why), Ok(after)) => BothEnds {
                before: Vec::new(),
                after,
                after_is_known: true,
                unread: Some(format!("where this branch began, {why}")),
            },
            (read_before, Err(why)) => {
                let mut packages = workspace.of_every_manifest(after);
                if let Ok(known) = read_before
                    && !known.is_empty()
                {
                    let had: BTreeSet<&str> =
                        before.manifests(workspace).map(directory_of).collect();
                    packages.retain(|package| {
                        !had.contains(package.directory.as_str())
                            || known
                                .iter()
                                .any(|known| known.directory == package.directory)
                    });
                }
                BothEnds {
                    before: Vec::new(),
                    after: packages,
                    after_is_known: false,
                    unread: Some(why),
                }
            }
        }
    }

    pub fn unread(&self) -> Option<&str> {
        self.unread.as_deref()
    }

    pub fn packages_now(&self) -> Option<&[Package]> {
        self.after_is_known.then_some(self.after.as_slice())
    }

    pub fn reached_by(
        &self,
        changed: &[String],
        reaches_all_from_outside: impl Fn(&str) -> bool,
    ) -> Vec<Reached<'_>> {
        let lies_in_one_of: Vec<(&String, BTreeSet<&str>)> = changed
            .iter()
            .map(|path| {
                let ends = [&self.before, &self.after];
                (
                    path,
                    ends.iter().filter_map(|end| holder(end, path)).collect(),
                )
            })
            .collect();
        let calls_for_all = |path: &str, held_by: &BTreeSet<&str>| {
            self.unread.is_some() || (held_by.is_empty() && reaches_all_from_outside(path))
        };
        let needs = self.needs();
        self.after
            .iter()
            .filter_map(|package| {
                let built_from = all_needed_by(&package.directory, &needs);
                let by: Vec<String> = lies_in_one_of
                    .iter()
                    .filter(|(path, held_by)| {
                        calls_for_all(path, held_by) || !held_by.is_disjoint(&built_from)
                    })
                    .map(|(path, _)| (*path).clone())
                    .collect();
                (!by.is_empty()).then_some(Reached { package, by })
            })
            .collect()
    }

    fn needs(&self) -> BTreeMap<&str, BTreeSet<&str>> {
        needs_of(self.before.iter().chain(&self.after))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltFrom<'a> {
    packages: &'a [Package],
    directories: BTreeSet<&'a str>,
}

impl<'a> BuiltFrom<'a> {
    pub fn of(package: &'a Package, packages: &'a [Package]) -> Option<BuiltFrom<'a>> {
        let directories = all_needed_by(&package.directory, &needs_of(packages));
        let known: BTreeSet<&str> = packages
            .iter()
            .map(|package| package.directory.as_str())
            .collect();
        directories.is_subset(&known).then_some(BuiltFrom {
            packages,
            directories,
        })
    }

    pub fn or_no_package_holds(&self, path: &str) -> bool {
        holder(self.packages, path).is_none_or(|held_by| self.directories.contains(held_by))
    }
}

fn needs_of<'p>(
    packages: impl IntoIterator<Item = &'p Package>,
) -> BTreeMap<&'p str, BTreeSet<&'p str>> {
    let mut needs: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for package in packages {
        needs
            .entry(&package.directory)
            .or_default()
            .extend(package.depends_on.iter().map(String::as_str));
    }
    needs
}

fn holder<'p>(packages: &'p [Package], path: &str) -> Option<&'p str> {
    packages
        .iter()
        .flat_map(|package| package.holds.iter().map(move |held| (held, package)))
        .filter(|(held, _)| lies_in(path, held))
        .max_by_key(|(held, _)| held.len())
        .map(|(_, package)| package.directory.as_str())
}

fn all_needed_by<'p>(
    package: &'p str,
    needs: &BTreeMap<&'p str, BTreeSet<&'p str>>,
) -> BTreeSet<&'p str> {
    let mut found = BTreeSet::from([package]);
    let mut to_follow = vec![package];
    while let Some(package) = to_follow.pop() {
        for needed in needs.get(package).into_iter().flatten() {
            if found.insert(needed) {
                to_follow.push(needed);
            }
        }
    }
    found
}
