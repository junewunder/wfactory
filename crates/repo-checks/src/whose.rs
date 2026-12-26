mod attributes;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use anyhow::{Context, bail};
use serde::Serialize;

use crate::paths::{self, TOP};
use attributes::Marked;

const INSTALLED_OR_BUILT: &[&str] = &["node_modules", "target"];
const LICENCES: &[&str] = &["license", "licence", "copying", "unlicense"];
const README: &str = "readme";
const CI_FOLDERS: &[&str] = &[
    ".buildkite",
    ".circleci",
    ".forgejo",
    ".gitea",
    ".github",
    ".gitlab",
    ".woodpecker",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Named {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case", tag = "why")]
pub enum Why {
    Named,
    InstalledOrBuilt,
    MarkedVendored,
    MarkedGenerated,
    AProjectOfItsOwn {
        licence: String,
        readme: String,
        ci: String,
    },
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Why::Named => write!(f, "named to be left out"),
            Why::InstalledOrBuilt => write!(f, "installed or built"),
            Why::MarkedVendored => write!(f, "marked linguist-vendored in .gitattributes"),
            Why::MarkedGenerated => write!(f, "marked linguist-generated in .gitattributes"),
            Why::AProjectOfItsOwn {
                licence,
                readme,
                ci,
            } => write!(f, "a project of its own, with {licence}, {readme} and {ci}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeftOut {
    pub folder: String,
    #[serde(flatten)]
    pub why: Why,
    pub files: usize,
    pub of: usize,
}

pub struct Judged {
    pub others: Vec<Option<Why>>,
    pub left_out: Vec<LeftOut>,
}

#[derive(Default)]
struct Signs {
    licence: Option<String>,
    readme: Option<String>,
    ci: Option<String>,
}

impl Signs {
    fn all(self) -> Option<Why> {
        Some(Why::AProjectOfItsOwn {
            licence: self.licence?,
            readme: self.readme?,
            ci: self.ci?,
        })
    }
}

struct Folders {
    include: BTreeSet<String>,
    exclude: BTreeSet<String>,
}

struct Whose<'a> {
    named: Folders,
    projects: BTreeMap<&'a str, Why>,
}

enum Is<'a> {
    Own,
    In(&'a str, Why),
    Marked(Why),
}

pub fn judge(top: &Path, files: &[(&[u8], String)], named: &Named) -> anyhow::Result<Judged> {
    let names: Vec<&str> = files.iter().map(|(_, name)| name.as_str()).collect();
    let total = held_by_each_folder(names.iter().copied());
    let is_there =
        |folder: &str| folder == TOP || total.contains_key(folder) || names.contains(&folder);
    let named = Folders::of(named, is_there)?;
    let mut projects = projects(&names);
    let asked: Vec<&[u8]> = files
        .iter()
        .map(|(bytes, _)| *bytes)
        .chain(projects.keys().map(|folder| folder.as_bytes()))
        .collect();
    let marks = attributes::of(top, &asked)?;
    let (of_files, of_projects) = marks
        .split_at_checked(files.len())
        .context("git told the attributes of fewer files than it was asked about")?;
    let mut of_projects = of_projects.iter();
    projects.retain(|_, _| {
        of_projects
            .next()
            .is_none_or(|marked| marked.vendored != Some(false))
    });
    let whose = Whose { named, projects };
    let found: Vec<Is<'_>> = names
        .iter()
        .zip(of_files)
        .map(|(name, marked)| whose.is(name, *marked))
        .collect();

    let mut marked: BTreeMap<&Why, Vec<&str>> = BTreeMap::new();
    let mut rows: BTreeMap<(&str, &Why), usize> = BTreeMap::new();
    for (name, is) in names.iter().zip(&found) {
        match is {
            Is::Own => {}
            Is::In(folder, why) => *rows.entry((folder, why)).or_default() += 1,
            Is::Marked(why) => marked.entry(why).or_default().push(name),
        }
    }
    for (why, names) in marked {
        let held = held_by_each_folder(names.iter().copied());
        for name in names {
            let parent = paths::parent(name);
            let whole = paths::upward(parent)
                .filter(|folder| *folder != TOP && held.get(folder) == total.get(folder))
                .last();
            *rows.entry((whole.unwrap_or(parent), why)).or_default() += 1;
        }
    }
    let left_out = rows
        .into_iter()
        .map(|((folder, why), files)| LeftOut {
            folder: paths::shown(folder),
            why: why.clone(),
            files,
            of: total.get(folder).copied().unwrap_or(files),
        })
        .collect();
    let others = found
        .into_iter()
        .map(|is| match is {
            Is::Own => None,
            Is::In(_, why) | Is::Marked(why) => Some(why),
        })
        .collect();
    Ok(Judged { others, left_out })
}

fn held_by_each_folder<'a>(names: impl Iterator<Item = &'a str>) -> HashMap<&'a str, usize> {
    let mut held = HashMap::new();
    for name in names {
        for folder in paths::upward(paths::parent(name)) {
            *held.entry(folder).or_default() += 1;
        }
    }
    held
}

fn is_called(file: &str, stem: &str) -> bool {
    file.get(..stem.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(stem))
        && file
            .get(stem.len()..)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '-', '_']))
}

fn projects<'a>(names: &[&'a str]) -> BTreeMap<&'a str, Why> {
    let mut signs: BTreeMap<&str, Signs> = BTreeMap::new();
    for name in names {
        let (folder, file) = (paths::parent(name), paths::file_name(name));
        if LICENCES.iter().any(|stem| is_called(file, stem)) {
            let at = signs.entry(folder).or_default();
            at.licence.get_or_insert_with(|| file.to_owned());
        } else if is_called(file, README) {
            let at = signs.entry(folder).or_default();
            at.readme.get_or_insert_with(|| file.to_owned());
        }
        for within in paths::upward(folder) {
            let ci = paths::file_name(within);
            if CI_FOLDERS.contains(&ci) {
                let at = signs.entry(paths::parent(within)).or_default();
                at.ci.get_or_insert_with(|| ci.to_owned());
            }
        }
    }
    signs
        .into_iter()
        .filter(|(folder, _)| *folder != TOP)
        .filter_map(|(folder, signs)| Some((folder, signs.all()?)))
        .collect()
}

impl Folders {
    fn of(named: &Named, is_there: impl Fn(&str) -> bool) -> anyhow::Result<Folders> {
        let read = |folders: &[String]| -> anyhow::Result<BTreeSet<String>> {
            folders
                .iter()
                .map(|folder| {
                    let path = paths::joined(TOP, folder).with_context(|| {
                        format!("{folder} is not a folder of the repository: name it by its path from the top, such as third_party/a")
                    })?;
                    if !is_there(&path) {
                        bail!("git lists no file in {folder}: name a folder by its path from the top of the repository, such as third_party/a");
                    }
                    Ok(path)
                })
                .collect()
        };
        let folders = Folders {
            include: read(&named.include)?,
            exclude: read(&named.exclude)?,
        };
        if let Some(both) = folders.include.intersection(&folders.exclude).next() {
            bail!(
                "{} is named both to be read and to be left out: name it once",
                paths::shown(both)
            );
        }
        Ok(folders)
    }
}

pub fn installed_or_built<'a>(name: &'a str, below: &str) -> Option<&'a str> {
    paths::upward(name)
        .take_while(|at| *at != below)
        .filter(|at| INSTALLED_OR_BUILT.contains(&paths::file_name(at)))
        .last()
}

impl Whose<'_> {
    fn is<'n>(&self, name: &'n str, marked: Marked) -> Is<'n> {
        for at in paths::upward(name) {
            if self.named.exclude.contains(at) {
                return Is::In(at, Why::Named);
            }
            if self.named.include.contains(at) {
                return match installed_or_built(name, at) {
                    Some(folder) => Is::In(folder, Why::InstalledOrBuilt),
                    None => Is::Own,
                };
            }
        }
        if let Some(folder) = installed_or_built(name, TOP) {
            return Is::In(folder, Why::InstalledOrBuilt);
        }
        if marked.vendored == Some(true) {
            return Is::Marked(Why::MarkedVendored);
        }
        let outermost = paths::upward(paths::parent(name))
            .filter_map(|at| Some((at, self.projects.get(at)?)))
            .last();
        if let Some((folder, why)) = outermost {
            return Is::In(folder, why.clone());
        }
        if marked.generated == Some(true) {
            return Is::Marked(Why::MarkedGenerated);
        }
        Is::Own
    }
}

#[cfg(test)]
mod tests {
    use super::{is_called, projects};

    #[test]
    fn a_project_of_its_own_has_a_licence_a_readme_and_a_ci_folder_side_by_side() {
        for (files, is_one) in [
            (&["LICENSE", "README.md", ".github/x.yml"][..], true),
            (
                &["Licence.txt", "readme", ".circleci/deep/config.yml"],
                true,
            ),
            (&["LICENSE-MIT", "README.rst", ".gitlab/a"], true),
            (&["LICENSE", "README.md"], false),
            (&["LICENSE", "README.md", ".github"], false),
            (&["LICENSE", "docs/README.md", ".github/x.yml"], false),
            (&["licensed.rs", "README.md", ".github/x.yml"], false),
        ] {
            let below: Vec<String> = files.iter().map(|file| format!("a/b/{file}")).collect();
            let below: Vec<&str> = below.iter().map(String::as_str).collect();
            let found = projects(&below);
            let expected: &[&str] = if is_one { &["a/b"] } else { &[] };
            assert_eq!(found.into_keys().collect::<Vec<_>>(), expected, "{files:?}");
            assert!(projects(files).is_empty(), "{files:?}");
        }
    }

    #[test]
    fn a_name_cut_inside_a_letter_is_no_licence() {
        assert!(!is_called("licens\u{e9}", "license"));
    }
}
