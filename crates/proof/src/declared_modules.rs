use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use crate::rust_source::{DeclaredModule, declared_modules};

const HOLDS_ITS_FOLDERS_MODULES: &str = "mod";
const CRATE_ROOTS: [&str; 2] = ["lib.rs", "main.rs"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reached {
    pub file: PathBuf,
    pub modules: Vec<String>,
    pub only_for_tests: bool,
}

pub struct SourceTree<'a> {
    top: &'a Path,
    declared: BTreeMap<PathBuf, Option<Vec<DeclaredModule>>>,
}

struct Place<'p> {
    file: &'p Path,
    modules: &'p [String],
    modules_beside_it: bool,
    only_for_tests: bool,
}

impl<'a> SourceTree<'a> {
    pub fn at(top: &'a Path) -> SourceTree<'a> {
        SourceTree {
            top,
            declared: BTreeMap::new(),
        }
    }

    pub fn reached_from(&mut self, root: &Path) -> Vec<Reached> {
        let mut found = Vec::new();
        let place = Place {
            file: root,
            modules: &[],
            modules_beside_it: true,
            only_for_tests: false,
        };
        self.enter(&place, &mut Vec::new(), &mut found);
        found
    }

    pub fn builds_only_for_tests(&mut self, file: &Path) -> bool {
        let mut reached = false;
        for folder in file.ancestors().skip(1) {
            for root in CRATE_ROOTS {
                for found in self.reached_from(&folder.join(root)) {
                    if found.file == file {
                        if !found.only_for_tests {
                            return false;
                        }
                        reached = true;
                    }
                }
            }
        }
        reached
    }

    fn enter(
        &mut self,
        place: &Place<'_>,
        on_the_way: &mut Vec<PathBuf>,
        found: &mut Vec<Reached>,
    ) {
        let file = place.file.to_path_buf();
        if on_the_way.contains(&file) {
            return;
        }
        let Some(declared) = self.declared_in(&file) else {
            return;
        };
        found.push(Reached {
            file: file.clone(),
            modules: place.modules.to_vec(),
            only_for_tests: place.only_for_tests,
        });
        on_the_way.push(file);
        for module in declared {
            let modules = [
                place.modules,
                &module.inside,
                std::slice::from_ref(&module.name),
            ];
            let modules = modules.concat();
            for (file, modules_beside_it) in files_of(place, &module) {
                let next = Place {
                    file: &file,
                    modules: &modules,
                    modules_beside_it,
                    only_for_tests: place.only_for_tests || module.only_for_tests,
                };
                self.enter(&next, on_the_way, found);
            }
        }
        on_the_way.pop();
    }

    fn declared_in(&mut self, file: &Path) -> Option<Vec<DeclaredModule>> {
        if let Some(known) = self.declared.get(file) {
            return known.clone();
        }
        let source = std::fs::read(self.top.join(file)).ok();
        let declared = source.map(|source| declared_modules(&String::from_utf8_lossy(&source)));
        self.declared.insert(file.to_path_buf(), declared.clone());
        declared
    }
}

fn files_of(place: &Place<'_>, module: &DeclaredModule) -> Vec<(PathBuf, bool)> {
    let folder = place.file.parent().unwrap_or(Path::new(""));
    let own_folder = if place.modules_beside_it {
        folder.to_path_buf()
    } else {
        place.file.with_extension("")
    };
    let inside = module.inside.iter().map(|name| in_a_path(name));
    if let Some(path) = &module.path {
        let from = if module.inside.is_empty() {
            folder.to_path_buf()
        } else {
            own_folder.join(inside.collect::<PathBuf>())
        };
        return vec![(without_steps_back(&from.join(path)), true)];
    }
    let folder = own_folder.join(inside.collect::<PathBuf>());
    let name = in_a_path(&module.name);
    vec![
        (folder.join(format!("{name}.rs")), false),
        (
            folder
                .join(name)
                .join(format!("{HOLDS_ITS_FOLDERS_MODULES}.rs")),
            true,
        ),
    ]
}

fn in_a_path(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

fn without_steps_back(path: &Path) -> PathBuf {
    let mut kept = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if kept.file_name().is_some() => {
                kept.pop();
            }
            part => kept.push(part),
        }
    }
    kept
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_reached_only_by_the_modules_that_declare_it() {
        let top = tempfile::tempdir().unwrap();
        for (file, source) in [
            (
                "a/src/lib.rs",
                "mod plain;\npub(crate) mod folder;\nmod inline { mod deep; }\ncfg_if! { if #[cfg(unix)] { mod by_a_macro; } }\n#[cfg(test)]\n#[path = \"../../b/shared.rs\"]\nmod renamed;\n// mod ghost;\nconst S: &str = \"mod ghost;\";\n",
            ),
            ("a/src/plain.rs", "mod below;\n"),
            ("a/src/plain/below.rs", ""),
            ("a/src/folder/mod.rs", "mod r#match;\n"),
            ("a/src/folder/match.rs", ""),
            ("a/src/inline/deep.rs", ""),
            ("a/src/by_a_macro.rs", ""),
            ("a/src/ghost.rs", ""),
            ("b/shared.rs", "mod beside;\n"),
            ("b/beside.rs", "#[path = \"shared.rs\"]\nmod round;\n"),
        ] {
            let path = top.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, source).unwrap();
        }
        let reached = SourceTree::at(top.path()).reached_from(Path::new("a/src/lib.rs"));
        let reached: Vec<(String, String)> = reached
            .into_iter()
            .map(|one| (one.file.display().to_string(), one.modules.join("::")))
            .collect();
        assert_eq!(
            reached,
            [
                ("a/src/lib.rs", ""),
                ("a/src/plain.rs", "plain"),
                ("a/src/plain/below.rs", "plain::below"),
                ("a/src/folder/mod.rs", "folder"),
                ("a/src/folder/match.rs", "folder::r#match"),
                ("a/src/inline/deep.rs", "inline::deep"),
                ("a/src/by_a_macro.rs", "by_a_macro"),
                ("b/shared.rs", "renamed"),
                ("b/beside.rs", "renamed::beside"),
            ]
            .map(|(file, modules)| (file.to_owned(), modules.to_owned()))
        );
    }

    #[test]
    fn a_file_builds_only_for_tests_when_every_way_to_it_is_through_a_test_module() {
        let top = tempfile::tempdir().unwrap();
        for (file, source) in [
            (
                "a/src/lib.rs",
                "#[cfg(test)]\nuse x::y;\nmod plain;\n#[cfg(test)]\npub(crate) mod plain_tests;\n#[cfg(test)]\n#[path = \"odd.rs\"]\nmod renamed;\n#[cfg(test)]\nmod both;\n#[cfg(not(test))]\nmod real;\n#[cfg(any(test, feature = \"test-util\"))]\npub mod fake;\n#[cfg(not(any(test, loom)))]\nmod unmodelled;\n#[cfg(test)]\nmod held { mod deep; }\nmod open { #[cfg(test)] mod nested; }\n",
            ),
            ("a/src/main.rs", "mod both;\n"),
            ("a/src/plain.rs", ""),
            ("a/src/plain_tests.rs", "mod world;\n"),
            ("a/src/plain_tests/world.rs", ""),
            ("a/src/odd.rs", ""),
            ("a/src/both.rs", ""),
            ("a/src/real.rs", ""),
            ("a/src/fake.rs", ""),
            ("a/src/unmodelled.rs", ""),
            ("a/src/held/deep.rs", ""),
            ("a/src/open/nested.rs", ""),
            ("a/src/ghost_tests.rs", ""),
        ] {
            let path = top.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, source).unwrap();
        }
        let mut sources = SourceTree::at(top.path());
        for (file, only_for_tests) in [
            ("lib.rs", false),
            ("plain.rs", false),
            ("plain_tests.rs", true),
            ("plain_tests/world.rs", true),
            ("odd.rs", true),
            ("both.rs", false),
            ("real.rs", false),
            ("fake.rs", false),
            ("unmodelled.rs", false),
            ("held/deep.rs", true),
            ("open/nested.rs", false),
            ("ghost_tests.rs", false),
        ] {
            let path = Path::new("a/src").join(file);
            assert_eq!(
                sources.builds_only_for_tests(&path),
                only_for_tests,
                "{file}"
            );
        }
    }
}
