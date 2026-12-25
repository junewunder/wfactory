mod scripts;
mod source;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::build::{Built, Executable, Part, Workspace};
use super::in_parallel;
use scripts::Scripts;
use source::{Known, Place, Source};

type Unread = String;

struct Read {
    path: PathBuf,
    source: Source,
}

#[derive(Default)]
pub struct Seen {
    pub reaching_outside: BTreeMap<PathBuf, String>,
    pub written_by_build_scripts: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
}

pub fn seen_by_tests(workspace: &Workspace, built: &Built, files: &[PathBuf]) -> Seen {
    let compiled: Vec<Result<Vec<PathBuf>, Unread>> = built
        .tests
        .iter()
        .map(|test| compiled_into(&workspace.root, &test.path))
        .collect();
    let own = compiled.iter().flatten().flatten().cloned().collect();
    let parts = built.parts.iter().map(|part| part.source.clone()).collect();
    let renamed = workspace.needs.values().flatten();
    let known = Known {
        libraries: renamed
            .filter_map(|needed| needed.renamed.clone())
            .chain(built.parts.iter().map(|part| part.name.clone()))
            .collect(),
        scripts: Scripts::that_lead_out(
            &workspace.root,
            built.tests.iter().map(Executable::package),
            files,
        ),
    };
    let reader = Reader {
        workspace,
        parts: &built.parts,
        written: &built.written_by_build_scripts,
        scripts: &known.scripts,
        own: in_parallel(own, |path| {
            let source = Source::of_a_test(&read(path)?, &known);
            Ok(Read {
                path: path.clone(),
                source,
            })
        }),
        linked: in_parallel(parts, |top| read_from(top, &known)),
    };
    let mut seen = Seen::default();
    for (test, compiled) in built.tests.iter().zip(compiled) {
        let path = test.path.clone();
        match compiled.and_then(|compiled| reader.sees(test, &compiled)) {
            Ok(Sees::Outside(why)) => {
                seen.reaching_outside.insert(path, why);
            }
            Ok(Sees::Written(folders)) => {
                seen.written_by_build_scripts.insert(path, folders);
            }
            Err(unread) => {
                let why = format!("cannot tell what it reads: {unread}");
                seen.reaching_outside.insert(path, why);
            }
        }
    }
    seen
}

enum Sees {
    Outside(String),
    Written(BTreeSet<PathBuf>),
}

struct Reader<'a> {
    workspace: &'a Workspace,
    parts: &'a [Part],
    written: &'a BTreeMap<PathBuf, BTreeSet<PathBuf>>,
    scripts: &'a Scripts,
    own: BTreeMap<PathBuf, Result<Read, Unread>>,
    linked: BTreeMap<PathBuf, Result<Vec<Read>, Unread>>,
}

impl Reader<'_> {
    fn sees(&self, test: &Executable, compiled: &[PathBuf]) -> Result<Sees, Unread> {
        let place = Place::of(&self.workspace.root, test.package());
        let mut own = Vec::new();
        for path in compiled {
            own.extend(self.own.get(path).map(Result::as_ref).transpose()?);
        }
        let mut written = self.written_for(&test.manifest, own.iter().copied())?;
        let mut linked = Vec::new();
        let mut in_its_process = own.clone();
        for part in self.linked_into(test, &own)? {
            let sources = self.sources_of(part)?;
            written.extend(self.written_for(&part.manifest, sources)?);
            let is_of_the_same_package = part.manifest == test.manifest;
            linked.extend(sources.iter().map(|read| (read, is_of_the_same_package)));
            if is_of_the_same_package && !part.is_program {
                in_its_process.extend(sources);
            }
        }
        let mut way_out = self.way_out(&own, &linked, &place);
        if way_out.is_none() {
            way_out = self.way_out_by_a_script(test.package(), &own, &linked, &in_its_process)?;
        }
        Ok(way_out.map_or(Sees::Written(written), Sees::Outside))
    }

    fn written_for<'a>(
        &self,
        manifest: &Path,
        sources: impl IntoIterator<Item = &'a Read>,
    ) -> Result<BTreeSet<PathBuf>, Unread> {
        let named = sources.into_iter().find_map(|read| {
            let line = read.source.names_what_a_build_script_wrote_at?;
            Some((read, line))
        });
        let Some((read, line)) = named else {
            return Ok(BTreeSet::new());
        };
        self.written.get(manifest).cloned().ok_or_else(|| {
            let how =
                "names the folder a build script writes to, and cargo did not say where it is";
            self.told(&read.path, line, how)
        })
    }

    fn way_out(&self, own: &[&Read], linked: &[(&Read, bool)], place: &Place) -> Option<String> {
        let of_the_test = own.iter().map(|read| (*read, true));
        let reach =
            of_the_test
                .chain(linked.iter().copied())
                .find_map(|(read, is_of_the_same_package)| {
                    let found = read.source.way_out_of(place, is_of_the_same_package)?;
                    Some(self.told(&read.path, found.line, &found.how))
                });
        reach
            .or_else(|| self.way_up_through_a_helper(own, linked))
            .or_else(|| self.start_in_a_folder_handed_on(own, linked))
            .or_else(|| self.look_around_from_here(own, linked))
    }

    fn start_in_a_folder_handed_on(
        &self,
        own: &[&Read],
        linked: &[(&Read, bool)],
    ) -> Option<String> {
        let all = || {
            own.iter()
                .copied()
                .chain(linked.iter().map(|(read, _)| *read))
        };
        let start = all().find_map(|read| {
            let given = read.source.starts_programs_in.first()?;
            Some(self.told(&read.path, given.line, "starts a program in a folder"))
        })?;
        let of_the_same_package = linked.iter().filter(|(_, is)| *is).map(|(read, _)| *read);
        let named = own
            .iter()
            .copied()
            .chain(of_the_same_package)
            .find_map(|read| {
                let named = read.source.names_a_folder_to_start_in.as_ref()?;
                Some(self.told(&read.path, named.line, &named.how))
            });
        let taken = || {
            own.iter().find_map(|read| {
                let taken = read.source.takes_the_current_folder.as_ref()?;
                Some(self.told(&read.path, taken.line, &taken.how))
            })
        };
        let named = named
            .or_else(taken)
            .or_else(|| self.folder_handed_out(own, linked))?;
        Some(format!("{start} that may be of the checkout: {named}"))
    }

    fn folder_handed_out(&self, own: &[&Read], linked: &[(&Read, bool)]) -> Option<String> {
        let of_linked = linked.iter().map(|(read, _)| *read);
        let all = own.iter().copied().chain(of_linked);
        let helpers: BTreeSet<&String> = all
            .flat_map(|read| &read.source.helpers_to_start_in)
            .collect();
        own.iter().find_map(|read| {
            let helper = helpers
                .iter()
                .find(|name| read.source.uses.contains(**name))?;
            let path = read.path.strip_prefix(&self.workspace.root);
            let path = path.unwrap_or(&read.path).display();
            Some(format!(
                "{path} uses {helper}, which names one of the checkout"
            ))
        })
    }

    fn look_around_from_here(&self, own: &[&Read], linked: &[(&Read, bool)]) -> Option<String> {
        if !own.iter().any(|read| read.source.starts_a_program_here) {
            return None;
        }
        let of_linked = || linked.iter().map(|(read, _)| *read);
        let starts_programs = of_linked().any(|read| !read.source.starts_programs_in.is_empty());
        let looks = of_linked().find_map(|read| {
            let asks = read.source.asks_where_it_is.as_ref();
            let looks = read.source.looks_around.as_ref();
            let looks = looks.or(asks.filter(|_| starts_programs))?;
            Some(self.told(&read.path, looks.line, &looks.how))
        })?;
        Some(format!(
            "starts a program and does not say where, and {looks}"
        ))
    }

    fn way_out_by_a_script(
        &self,
        package: &Path,
        own: &[&Read],
        linked: &[(&Read, bool)],
        in_its_process: &[&Read],
    ) -> Result<Option<String>, Unread> {
        let Some(any) = self.scripts.in_package(package)? else {
            return Ok(None);
        };
        let of_the_same_package = linked.iter().filter(|(_, is)| *is).map(|(read, _)| *read);
        let of_the_package: Vec<&Read> = own.iter().copied().chain(of_the_same_package).collect();
        let of_others: Vec<&Read> = linked
            .iter()
            .filter(|(_, is_of_the_same_package)| !is_of_the_same_package)
            .map(|(read, _)| *read)
            .collect();
        let looks_into_its_folder = || {
            let by_itself = of_the_package.iter().find_map(|read| {
                let folder = read.source.names_a_folder_to_start_in.as_ref()?;
                Some((*read, folder))
            });
            let where_it_runs = || {
                in_its_process.iter().find_map(|read| {
                    let source = &read.source;
                    let named = source.names_the_current_folder.as_ref();
                    Some((*read, named.or(source.starts_anything_here.as_ref())?))
                })
            };
            let by_a_library = || {
                of_others
                    .iter()
                    .find_map(|read| Some((*read, read.source.lists_the_current_folder.as_ref()?)))
            };
            let beside_a_file = || {
                let mut all = own.iter().chain(linked.iter().map(|(read, _)| read));
                let up = all.find_map(|read| Some((read, read.source.goes_up_at?)));
                let (read, line) = up?;
                let up = self.told(&read.path, line, "goes up from a path");
                let given = self.names_a_file(package, &of_the_package, in_its_process)?;
                Some(format!("{given}, {up}"))
            };
            let looks = by_itself.or_else(where_it_runs).or_else(by_a_library);
            let looks = looks.map(|(read, looks)| self.told(&read.path, looks.line, &looks.how));
            let looks = looks
                .or_else(|| self.folder_handed_out(own, linked))
                .or_else(beside_a_file)?;
            Some(format!(
                "may find a script in its package: {looks}, and {any}"
            ))
        };
        let names_one = |read: &&Read| {
            let named = read.source.scripts.iter();
            let mut named = named.filter(|named| named.package == package);
            let named = named.find(|named| {
                of_the_package.iter().any(|own| own.path == read.path)
                    || !named.is_looked_for_in_a_given_folder
                    || named.constant.as_ref().is_some_and(|constant| {
                        let used = |read: &&Read| read.source.constants.contains(constant);
                        let handed_on =
                            |read: &&Read| read.source.constants_handed_on.contains(constant);
                        of_the_package.iter().any(used) || of_others.iter().any(handed_on)
                    })
            })?;
            let names = self.told(&read.path, named.line, "names a script or what holds one");
            Some(format!("{names}: {}", named.way_out))
        };
        let all = of_the_package.iter().chain(&of_others);
        Ok(all
            .filter_map(names_one)
            .next()
            .or_else(looks_into_its_folder))
    }

    fn names_a_file(
        &self,
        package: &Path,
        of_the_package: &[&Read],
        in_its_process: &[&Read],
    ) -> Option<String> {
        let from_the_package = of_the_package.iter().find_map(|read| {
            let line = read.source.names_its_own_package_at?;
            Some(self.told(&read.path, line, "names a path of its package"))
        });
        from_the_package.or_else(|| {
            in_its_process.iter().find_map(|read| {
                let mut paths = read.source.relative_paths.iter();
                let named = paths.find(|named| named.is_a_path_of(package))?;
                let how = format!("names {}", named.path);
                Some(self.told(&read.path, named.line, &how))
            })
        })
    }

    fn way_up_through_a_helper(&self, own: &[&Read], linked: &[(&Read, bool)]) -> Option<String> {
        let all = linked.iter().map(|(read, _)| *read);
        let helpers: BTreeSet<&String> = own
            .iter()
            .copied()
            .chain(all)
            .flat_map(|read| &read.source.helpers_that_name_a_folder)
            .collect();
        let used_in =
            |names: &BTreeSet<String>| helpers.iter().copied().find(|name| names.contains(*name));
        let of_the_same_package = linked.iter().filter(|(_, is)| *is).map(|(read, _)| read);
        own.iter().chain(of_the_same_package).find_map(|read| {
            let goes_up = || {
                let line = read.source.goes_up_at?;
                let helper = used_in(&read.source.uses)?;
                let how = format!(
                    "goes up from a folder, in a file that uses {helper}, which names one of the checkout"
                );
                Some(self.told(&read.path, line, &how))
            };
            let starts_there = || {
                read.source.starts_programs_in.iter().find_map(|given| {
                    let helper = used_in(&given.names)?;
                    let how = format!(
                        "starts a program in the folder of {helper}, which names one of the checkout"
                    );
                    Some(self.told(&read.path, given.line, &how))
                })
            };
            goes_up().or_else(starts_there)
        })
    }

    fn linked_into<'a>(
        &'a self,
        test: &Executable,
        own: &[&'a Read],
    ) -> Result<Vec<&'a Part>, Unread> {
        let is_handed_over = |part: &&Part| {
            part.is_program && part.manifest == test.manifest && !test.programs.is_empty()
        };
        let mut linked: Vec<&Part> = self.parts.iter().filter(is_handed_over).collect();
        let mut callers = own.to_vec();
        for program in &linked {
            callers.extend(self.sources_of(program)?);
        }
        let mut seen = BTreeSet::new();
        let mut waiting = vec![(&test.manifest, callers)];
        while let Some((manifest, callers)) = waiting.pop() {
            for (library, called) in self.libraries_for(manifest) {
                let is_called = callers
                    .iter()
                    .any(|caller| caller.source.libraries.contains(&called));
                if is_called && seen.insert(&library.source) {
                    linked.push(library);
                    let sources = self.sources_of(library)?;
                    waiting.push((&library.manifest, sources.iter().collect()));
                }
            }
        }
        Ok(linked)
    }

    fn sources_of(&self, part: &Part) -> Result<&[Read], Unread> {
        match self.linked.get(&part.source) {
            Some(Ok(sources)) => Ok(sources),
            Some(Err(unread)) => Err(unread.clone()),
            None => Err(format!("{} was not read", part.source.display())),
        }
    }

    fn libraries_for(&self, manifest: &Path) -> Vec<(&Part, String)> {
        let library = |of: &Path| {
            self.parts
                .iter()
                .find(|part| !part.is_program && part.manifest == of)
        };
        let own = library(manifest).map(|part| (part, part.name.clone()));
        let others = self.workspace.needs.get(manifest).into_iter().flatten();
        own.into_iter()
            .chain(others.filter_map(|needed| {
                let part = library(&needed.manifest)?;
                let called = needed.renamed.clone().unwrap_or_else(|| part.name.clone());
                Some((part, called))
            }))
            .collect()
    }

    fn told(&self, path: &Path, line: usize, how: &str) -> String {
        told(&self.workspace.root, path, line, how)
    }
}

fn told(root: &Path, path: &Path, line: usize, how: &str) -> String {
    let path = path.strip_prefix(root).unwrap_or(path);
    format!("{}:{line} {how}", path.display())
}

fn read(path: &Path) -> Result<String, Unread> {
    std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn compiled_into(root: &Path, program: &Path) -> Result<Vec<PathBuf>, Unread> {
    let mut listed_in = program.as_os_str().to_owned();
    listed_in.push(".d");
    let sources: Vec<PathBuf> = read(Path::new(&listed_in))?
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.strip_suffix(':'))
        .map(|path| root.join(path.replace("\\ ", " ")))
        .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
        .collect();
    if sources.is_empty() {
        return Err(format!(
            "{} lists no Rust source, so its format may have changed",
            listed_in.display()
        ));
    }
    Ok(sources)
}

fn read_from(top: &Path, known: &Known) -> Result<Vec<Read>, Unread> {
    let mut found = Vec::new();
    let mut waiting = vec![(top.to_path_buf(), true)];
    while let Some((path, is_placed_by_its_path)) = waiting.pop() {
        let beside = path.parent().unwrap_or(Path::new("."));
        let names_its_folder = is_placed_by_its_path || path.ends_with("mod.rs");
        let below = if names_its_folder {
            beside.to_path_buf()
        } else {
            path.with_extension("")
        };
        let text = read(&path)?;
        let source = Source::of_a_linked_part(&text, known);
        for module in &source.modules {
            let candidates = match &module.at {
                Some(at) => vec![beside.join(at)],
                None => vec![
                    below.join(format!("{}.rs", module.name)),
                    below.join(&module.name).join("mod.rs"),
                ],
            };
            let file = candidates.into_iter().find(|file| file.is_file());
            let file = file.ok_or_else(|| {
                format!(
                    "{} names the module {}, whose file is not where such a file belongs",
                    path.display(),
                    module.name
                )
            })?;
            waiting.push((file, module.at.is_some()));
        }
        found.push(Read { path, source });
    }
    Ok(found)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn way_out_of(test: &str) -> Option<String> {
        way_out_beside(test, "", true)
    }

    fn way_out_beside(test: &str, library: &str, is_of_the_same_package: bool) -> Option<String> {
        let workspace = Workspace {
            tests: BTreeMap::new(),
            targets: BTreeMap::new(),
            root: PathBuf::from("/checkout"),
            target_folder: PathBuf::from("/checkout/target"),
            needs: BTreeMap::new(),
        };
        let known = Known::default();
        let reader = Reader {
            workspace: &workspace,
            parts: &[],
            written: &BTreeMap::new(),
            scripts: &known.scripts,
            own: BTreeMap::new(),
            linked: BTreeMap::new(),
        };
        let read = Read {
            path: workspace.root.join("crates/door/tests/opens.rs"),
            source: Source::of_a_test(test, &known),
        };
        let place = Place::of(&workspace.root, &workspace.root.join("crates/door"));
        let library = Read {
            path: workspace.root.join("crates/library/src/lib.rs"),
            source: Source::of_a_linked_part(library, &known),
        };
        reader.way_out(&[&read], &[(&library, is_of_the_same_package)], &place)
    }

    fn way_out_by_a_script(test: &str, library: &str) -> Option<String> {
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join("crates/door");
        let files: Vec<PathBuf> = [
            ("leads.sh", "cat ../../README.md\n"),
            ("steps/first.sh", "sh ./leads.sh\n"),
            ("steps.toml", "run = 'steps/first.sh'\n"),
            ("each", "#!/bin/sh\nfor step in *; do sh \"$step\"; done\n"),
            ("stays.sh", "echo leads nowhere\n"),
            ("tests/key.txt", "leads.shell\n"),
            ("tests/opens.rs", "\"leads.sh\""),
        ]
        .into_iter()
        .map(|(path, contents)| {
            let path = package.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, contents).unwrap();
            path
        })
        .collect();
        let known = Known {
            scripts: Scripts::that_lead_out(root.path(), [package.as_path()], &files),
            ..Known::default()
        };
        let workspace = Workspace {
            tests: BTreeMap::new(),
            targets: BTreeMap::new(),
            root: root.path().to_path_buf(),
            target_folder: root.path().join("target"),
            needs: BTreeMap::new(),
        };
        let reader = Reader {
            workspace: &workspace,
            parts: &[],
            written: &BTreeMap::new(),
            scripts: &known.scripts,
            own: BTreeMap::new(),
            linked: BTreeMap::new(),
        };
        let read = Read {
            path: package.join("tests/opens.rs"),
            source: Source::of_a_test(test, &known),
        };
        let library = Read {
            path: root.path().join("crates/kit/src/lib.rs"),
            source: Source::of_a_linked_part(library, &known),
        };
        reader
            .way_out_by_a_script(&package, &[&read], &[(&library, false)], &[&read])
            .unwrap()
    }

    #[test]
    fn a_script_a_test_can_reach_leads_it_out_however_it_is_reached() {
        for test in [
            r#"const LEADS: &str = include_str!("../leads.sh");"#,
            r#"fn a() { sh(concat!(env!("CARGO_MANIFEST_DIR"), "/leads.sh")); }"#,
            r#"fn a() { sh("cd x\nleads.sh") }"#,
            r#"fn a() { sh(format!("{name}.sh")); }"#,
            r#"fn a() { sh(name.with_extension("sh")); }"#,
            r#"fn a() { sh(name + ".sh"); }"#,
            r#"fn a() { sh("steps/first.sh"); }"#,
            r#"fn a() { sh("steps.toml"); }"#,
            r#"fn a() { sh("each"); }"#,
            r#"fn a() { read_dir("steps"); }"#,
            r#"fn a() { read_dir("."); }"#,
            r#"fn a() { each_in(Path::new("")); }"#,
            r#"fn a() { each_in(PathBuf::from("")); }"#,
            "fn a() { each_in(PathBuf::new()); }",
            r#"fn a() { kit::a("greet", "."); }"#,
            r#"fn a() { kit::a("greet", "./"); }"#,
            r#"fn a() { kit::a(&["greet", "."]); }"#,
            r#"fn a() { let here = "."; kit::a("greet", here); }"#,
            r#"const HERE: &str = "."; fn a() { kit::a("greet", HERE); }"#,
            r#"fn a() { kit::a("greet", given.unwrap_or_else(|| ".")); }"#,
            r#"fn a() { let mut given = Vec::new(); given.push("."); kit::a(given); }"#,
            r#"fn a() { kit::a("greet", "tests/.."); }"#,
            r#"fn a() { each_in(Path::new("tests").parent().unwrap()); }"#,
            r#"fn a() { each_in(&std::env::current_dir().unwrap()); }"#,
            r#"fn a() { each_in(Path::new(env!("CARGO_MANIFEST_DIR"))); }"#,
            r#"fn a() { Command::new("sh").arg(given).status(); }"#,
            r#"fn a() { Command::new(DOOR).status(); }"#,
            "fn a() { sh(kit::LEADS); }",
        ] {
            let library = r#"pub const LEADS: &str = "leads.sh";"#;
            assert!(way_out_by_a_script(test, library).is_some(), "{test}");
        }
        for library in [
            r#"pub fn a() { Command::new("sh").arg("leads.sh").status(); }"#,
            r#"pub const LEADS: &str = include_str!("../../door/leads.sh");"#,
            r#"const LEADS: &str = "leads.sh"; pub fn a() { sh(LEADS); }"#,
            r#"const LEADS: &str = "leads.sh"; pub fn a() { sh(format!("./{LEADS}")); }"#,
            r#"const LEADS: [&str; 1] = ["leads.sh"]; pub fn a() { LEADS.map(sh); }"#,
            r#"const LEADS: &str = "leads.sh"; mod a { use super::LEADS as STEP; pub fn a(at: &Path) { sh(at.join(STEP)); } }"#,
            r#"pub fn a() { sh(Path::new("door").join("leads.sh")); }"#,
            r#"pub fn a() { let here = current_dir().unwrap(); sh(here.join("leads.sh")); }"#,
            r#"pub fn a() { for step in read_dir(".").unwrap() { sh(step); } }"#,
            r#"pub fn a() { Command::new("sh").args(["-c", "ls | sh"]).status(); }"#,
        ] {
            let found = way_out_by_a_script("fn a() { kit::a(); }", library);
            assert!(found.is_some(), "{library}");
        }
    }

    #[test]
    fn a_library_that_looks_for_a_script_finds_it_only_in_the_folder_it_is_given() {
        const TAKES_A_FOLDER: [&str; 2] = [
            r#"pub fn a(at: &Path) { sh(at.join("leads.sh")); }"#,
            r#"pub fn a(at: &str) { Command::new("sh").arg(Path::new(at).join("leads.sh")).status(); }"#,
        ];
        const TAKES_A_FILE: [&str; 4] = [
            r#"pub fn a(file: &Path) { sh(file.with_file_name("leads.sh")); }"#,
            r#"pub fn a(file: &Path) { let mut at = file.to_owned(); at.set_file_name("leads.sh"); sh(at); }"#,
            r#"pub fn a(file: &Path) { let at = file.parent().unwrap(); sh(at.join("leads.sh")); }"#,
            r#"pub const LEADS: &str = "leads.sh"; pub fn a(file: &Path) { sh(file.with_file_name(LEADS)); }"#,
        ];
        const HANDS_OVER_A_FOLDER: [&str; 5] = [
            r#"fn a() { kit::a(Path::new(env!("CARGO_MANIFEST_DIR"))); }"#,
            r#"fn a() { kit::a(Path::new(".")); }"#,
            r#"fn a() { kit::a("greet", "."); }"#,
            r#"fn a() { let here = "."; kit::a("greet", here); }"#,
            r#"const HERE: &str = "."; fn a() { kit::a("greet", HERE); }"#,
        ];
        const HANDS_OVER_A_FILE: [&str; 5] = [
            r#"fn a() { kit::a(&Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md")); }"#,
            r#"fn a() { kit::a(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md")); }"#,
            r#"fn a() { kit::a(Path::new("Cargo.toml")); }"#,
            r#"fn a() { kit::a("tests/key.txt"); }"#,
            r#"fn a() { let file = PathBuf::from("Cargo.toml"); kit::a(&file); }"#,
        ];
        const HANDS_OVER_NOTHING_OF_ITS_PACKAGE: [&str; 5] = [
            "fn a() { kit::a(folder.path()); }",
            r#"fn a() { kit::a(&folder.path().join("tests/key.txt")); }"#,
            r#"fn a() { kit::a(&folder.path().join(Path::new("Cargo.toml"))); }"#,
            r#"fn a() { kit::a(folder.path()); assert!(shown == "." || shown.replace("x", ".").is_empty()); }"#,
            r#"fn a() { kit::a(folder.path()); assert_eq!(steps, ["tests", "greeting.txt", "a. b"]); }"#,
        ];
        let is_found = |test: &str, library: &str| way_out_by_a_script(test, library).is_some();
        for library in TAKES_A_FOLDER.into_iter().chain(TAKES_A_FILE) {
            for test in HANDS_OVER_A_FOLDER {
                assert!(is_found(test, library), "{test} beside {library}");
            }
            for test in HANDS_OVER_NOTHING_OF_ITS_PACKAGE {
                let found = way_out_by_a_script(test, library);
                assert_eq!(found, None, "{test} beside {library}");
            }
        }
        for test in HANDS_OVER_A_FILE {
            for library in TAKES_A_FILE {
                assert!(is_found(test, library), "{test} beside {library}");
            }
            for library in TAKES_A_FOLDER {
                assert!(!is_found(test, library), "{test} beside {library}");
            }
        }
    }

    #[test]
    fn a_script_no_source_can_reach_does_not_lead_a_test_out() {
        for test in [
            "fn a() {}",
            r#"fn a() { read("tests/key.txt"); }"#,
            r#"fn a() { sh(concat!(env!("CARGO_MANIFEST_DIR"), "/stays.sh")); }"#,
            r#"fn a() { Command::new(DOOR).current_dir(folder.path()).status(); }"#,
            r#"fn a() { Command::new("kill").arg(started).status(); }"#,
        ] {
            assert_eq!(way_out_by_a_script(test, ""), None, "{test}");
        }
        for library in [
            r#"#[command(about = "Run it", after_help = "Writes leads.sh")] struct Asked;"#,
            r#"#[cfg(test)] mod tests { fn a() { sh("leads.sh"); } }"#,
            r#"pub fn a() { Command::new("list").about("Lists every *.patch"); }"#,
            r#"pub fn a() { read_dir(given); }"#,
        ] {
            assert_eq!(way_out_by_a_script("fn a() {}", library), None, "{library}");
        }
    }

    #[test]
    fn a_folder_named_in_one_file_and_started_in_by_another_is_found() {
        const GIT: &str = r#"pub fn git(dir: &Path) { Command::new("git").current_dir(dir); }"#;
        let grep = |folder: &str| format!("{GIT} fn a() {{ git({folder}); }}");
        let package =
            r#"pub fn package() -> &'static Path { Path::new(env!("CARGO_MANIFEST_DIR")) }"#;
        let here = "pub fn here() -> PathBuf { std::env::current_dir().unwrap() }";
        let root = r#"fn package() -> PathBuf { env!("CARGO_MANIFEST_DIR").into() } pub fn root() -> PathBuf { var_os("ROOT").map_or_else(package, PathBuf::from) }"#;
        let named = r#"fn a() { git(Path::new(env!("CARGO_MANIFEST_DIR"))); }"#;
        for (test, library, is_of_the_same_package) in [
            (grep("door::package()"), package, true),
            (grep("&kit::here()"), here, false),
            (
                String::from("fn a() { kit::root().parent(); }"),
                root,
                false,
            ),
            (named.to_owned(), GIT, true),
            (named.to_owned(), GIT, false),
        ] {
            let found = way_out_beside(&test, library, is_of_the_same_package);
            assert!(found.is_some(), "{test} beside {library}");
        }
        assert_eq!(way_out_beside(&grep("folder.path()"), here, false), None);
    }

    #[test]
    fn every_way_out_of_the_package_a_test_can_write_is_found() {
        for source in [
            r#"fn a() { read("../../README.md"); }"#,
            r#"fn a() { read(concat!(env!("CARGO_MANIFEST_DIR"), "/../lock/key.txt")); }"#,
            r#"fn a() { package().join("tests/../../lock"); }"#,
            r#"fn a() { package().join(".."); }"#,
            r##"fn a() { sh(r#"cat "$HOME" ../key"#); }"##,
            r#"fn a() { git(&["--git-dir=../../.git", "log"]); }"#,
            r#"fn a() { sh("cd x\n../key"); }"#,
            r#"fn a() { read(format!("{here}/../key")); }"#,
            r#"fn a() { Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2); }"#,
            r#"fn a() { let mut at = PathBuf::from(var("CARGO_MANIFEST_DIR")); at.pop(); }"#,
            r#"fn a() { let here = std::env::current_dir().unwrap(); here.parent(); }"#,
            r#"fn a() { Path::new(env!("CARGO_BIN_EXE_door")).parent(); }"#,
            r#"fn a() { let door = Path::new(env!("CARGO_BIN_EXE_door")); door.parent(); }"#,
            r#"const DOOR: &str = env!("CARGO_BIN_EXE_door"); fn a() { Path::new(DOOR).parent(); }"#,
            r#"fn a() { Command::new("git").args(["log"]).output(); }"#,
            r#"fn a() { Command::new(var_os("CARGO").unwrap()).arg("metadata"); }"#,
            r#"fn a() { Command::new(DOOR).current_dir(env!("CARGO_MANIFEST_DIR")); }"#,
            r#"fn a() { Command::new("git").args(["-C", env!("CARGO_MANIFEST_DIR"), "log"]); }"#,
            r#"fn a() { std::env::current_exe().unwrap().parent().unwrap().join("other"); }"#,
            r#"fn a() { let mut at = current_exe().unwrap(); at.set_file_name("other"); }"#,
            r#"fn a() { Path::new(env!("CARGO_TARGET_TMPDIR")).ancestors().nth(2); }"#,
            r#"fn a() { Command::new("git").current_dir(env!("CARGO_TARGET_TMPDIR")); }"#,
            r#"fn a() { read(concat!(env!("OUT_DIR"), "/../key.txt")); }"#,
            r#"fn a() { Path::new(env!("OUT_DIR")).ancestors().nth(5); }"#,
            r#"fn a() { Command::new("git").arg("log").current_dir(env!("OUT_DIR")); }"#,
            r#"fn a() { sh("cat \"$(git rev-parse --show-toplevel)/README.md\""); }"#,
            r#"fn a() { sh("cat $(git rev-parse --show-cdup)README.md") } fn b() { door.current_dir(at); }"#,
            r#"const HERE: &str = file!();"#,
            r#"fn git(dir: &Path) { Command::new("git").arg("grep").current_dir(dir); } fn a() { git(Path::new(env!("CARGO_MANIFEST_DIR"))); }"#,
            r#"fn a() { let here = Path::new(env!("CARGO_MANIFEST_DIR")); Command::new("git").args(["log"]).current_dir(here); }"#,
            r#"fn a() { let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("src"); Command::new("cargo").current_dir(here); }"#,
            r#"fn a() { let here = var("CARGO_MANIFEST_DIR"); Command::new("git").arg("-C").arg(here); }"#,
            r#"fn a() { let here = std::env::current_dir().unwrap(); Command::new(DOOR).current_dir(&here); }"#,
            r#"fn git(dir: &Path) { Command::new("git").current_dir(dir); } fn a() { git(Path::new(".")); }"#,
            r#"fn log(dir: &str, of: &str) { Command::new("git").arg(of).current_dir(dir); } fn a() { log(env!("CARGO_MANIFEST_DIR"), "key.md"); }"#,
            r#"fn a() { Command::new("git").args(["log"]).current_dir("tests"); }"#,
            r#"fn a() { Command::new("git").args(["-C", ".", "log"]); }"#,
            r#"fn a() { let keys = include_str!(concat!(env!("OUT_DIR"), "/keys.txt")); Command::new("git").args(["log"]).output(); }"#,
            r#"fn a() { let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"); Command::new("cargo").args(["metadata", "--manifest-path"]).arg(&manifest).output(); }"#,
            r#"fn cargo(manifest: &Path) { Command::new("cargo").arg("metadata").arg("--manifest-path").arg(manifest); } fn a() { cargo(&Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")); }"#,
            r#"const MANIFEST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"); fn cargo(manifest: &str) { Command::new("cargo").args(["metadata", "--manifest-path", manifest]); } fn a() { cargo(MANIFEST); }"#,
            r#"#[cfg(test)] mod tests { fn a() { read("../../README.md"); } }"#,
        ] {
            assert!(way_out_of(source).is_some(), "{source}");
        }
    }

    #[test]
    fn what_stays_in_the_package_or_in_the_programs_own_bytes_is_not_a_way_out() {
        for source in [
            r#"const README: &str = include_str!("../../../README.md");"#,
            r#"#[path = "../../lock/tests/support/mod.rs"] mod support;"#,
            r#"fn a() { Path::new(env!("CARGO_MANIFEST_DIR")).join("../door/tests/key.txt"); }"#,
            r#"fn a() { Path::new(env!("CARGO_MANIFEST_DIR")).join("src"); }"#,
            r#"fn a(path: &Path) { path.parent(); }"#,
            r#"fn a() { println!("waits..."); let b = 0..2; git("main..branch"); }"#,
            r#"fn a() { Command::new("git").current_dir(folder.path()); }"#,
            r#"fn a() { Command::new("git").args(["-C", folder]); }"#,
            r#"fn a() { Command::new("git").current_dir(folder).args(["-C", "repo", "log"]); }"#,
            r#"fn a() { let gh = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/gh.sh"); Command::new("bash").arg(gh).current_dir(folder); }"#,
            r#"fn a() { read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/key.txt")); Command::new("git").current_dir(folder); }"#,
            r#"include!(concat!(env!("OUT_DIR"), "/keys.rs"));"#,
            r#"fn a() { read(concat!(env!("OUT_DIR"), "/key.txt")); }"#,
            r#"fn a() { tempdir_in(env!("CARGO_TARGET_TMPDIR")); Command::new(current_exe()); }"#,
            r#"fn a() { Command::new("sh").args(["-c", "git rev-parse --show-toplevel"]).current_dir(at); }"#,
            r#"fn a() { git(tree, &["rev-parse", "--show-toplevel"]); }"#,
            r#"fn a() { Command::new("true").output(); }"#,
            r#"fn a() { if file != "Cargo.toml" {} }"#,
            r#"fn a() { read(env!("CARGO_BIN_EXE_door")); self.exe.with_file_name("b"); }"#,
            r#"fn a() { run(env!("CARGO_BIN_EXE_door"), dir.path().parent()); }"#,
            r#"fn a() { matches!(part, "" | "." | "..") || part == ".." || part.contains(".."); }"#,
        ] {
            assert_eq!(way_out_of(source), None, "{source}");
        }
    }

    struct SeenByName {
        root: PathBuf,
        seen: Seen,
        _files: tempfile::TempDir,
    }

    impl SeenByName {
        fn among(packages: &[(&str, &str)], sources: &[(&str, &str)]) -> SeenByName {
            let files = tempfile::tempdir().unwrap();
            let members: Vec<&str> = packages.iter().map(|(name, _)| *name).collect();
            let mut written = vec![(
                String::from("Cargo.toml"),
                format!("[workspace]\nresolver = \"3\"\nmembers = {members:?}\n"),
            )];
            written.extend(packages.iter().map(|(name, needs)| {
                let manifest = format!(
                    "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\n{needs}"
                );
                (format!("{name}/Cargo.toml"), manifest)
            }));
            let given = |(path, contents): &(&str, &str)| (path.to_string(), contents.to_string());
            written.extend(sources.iter().map(given));
            for (path, contents) in &written {
                let path = files.path().join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, contents).unwrap();
            }
            let workspace = Workspace::of(files.path()).unwrap();
            let root = workspace.root.clone();
            let mut built = Built {
                tests: Vec::new(),
                parts: Vec::new(),
                written_by_build_scripts: BTreeMap::new(),
            };
            for (path, _) in sources {
                let source = root.join(path);
                let (package, within) = path.split_once('/').unwrap();
                let manifest = root.join(package).join("Cargo.toml");
                if within == "src/lib.rs" {
                    built.parts.push(Part {
                        manifest,
                        name: String::from(package),
                        source,
                        is_program: false,
                    });
                } else if within == "build.rs" {
                    let folder = root.join("target/out");
                    built
                        .written_by_build_scripts
                        .insert(manifest, [folder].into());
                } else if within.starts_with("tests/") {
                    let program = root.join(path.replace('/', "-"));
                    let compiled = format!("{0}.d: {path}\n\n{path}:\n", program.display());
                    std::fs::write(format!("{}.d", program.display()), compiled).unwrap();
                    built.tests.push(Executable {
                        path: program,
                        source,
                        manifest,
                        title: path.to_string(),
                        programs: Vec::new(),
                    });
                }
            }
            let listed: Vec<PathBuf> = written.iter().map(|(path, _)| root.join(path)).collect();
            SeenByName {
                seen: seen_by_tests(&workspace, &built, &listed),
                root,
                _files: files,
            }
        }

        fn outside(&self) -> BTreeMap<&str, &str> {
            let outside = self.seen.reaching_outside.iter();
            outside
                .map(|(program, why)| (self.name_of(program), why.as_str()))
                .collect()
        }

        fn reading_what_a_build_script_wrote(&self) -> Vec<&str> {
            let written = self.seen.written_by_build_scripts.iter();
            written
                .filter(|(_, folders)| folders.contains(&self.root.join("target/out")))
                .map(|(program, _)| self.name_of(program))
                .collect()
        }

        fn name_of<'a>(&self, program: &'a Path) -> &'a str {
            let name = program.strip_prefix(&self.root).unwrap().to_str().unwrap();
            name.strip_prefix("apart-tests-").unwrap()
        }
    }

    #[test]
    fn a_test_is_led_outside_by_its_own_library_a_renamed_one_or_git_and_not_by_a_build_script() {
        let seen = SeenByName::among(
            &[
                (
                    "apart",
                    "made = { path = \"../made\" }\nkit = { package = \"tools\", path = \"../tools\" }\n",
                ),
                ("made", ""),
                ("tools", ""),
            ],
            &[
                (
                    "apart/src/lib.rs",
                    r#"pub fn here() -> &'static std::path::Path { std::path::Path::new(env!("CARGO_MANIFEST_DIR")) }"#,
                ),
                ("made/build.rs", "fn main() {}"),
                (
                    "made/src/lib.rs",
                    r#"
#[cfg(false)]
#[path = "../program/main.rs"]
mod compiled_by_the_build_script;
pub fn key() -> String { std::fs::read_to_string(concat!(env!("OUT_DIR"), "/key.txt")).unwrap() }
pub fn number() -> u8 { 1 }
"#,
                ),
                ("made/program/main.rs", "mod part;\nfn main() {}\n"),
                ("made/program/part.rs", ""),
                ("tools/src/lib.rs", "pub mod files;\n"),
                (
                    "tools/src/files.rs",
                    r#"pub fn readme() -> String { std::fs::read_to_string("../README.md").unwrap() }"#,
                ),
                (
                    "apart/tests/beside_a_build_script.rs",
                    "#[test]\nfn beside() { assert_eq!(made::number(), 1) }\n",
                ),
                (
                    "apart/tests/by_a_build_script.rs",
                    r#"#[test] fn made() { assert!(!made::key().contains("broken")) }"#,
                ),
                (
                    "apart/tests/by_its_own_library.rs",
                    r#"#[test] fn climbs() { let readme = apart::here().parent().unwrap().join("README.md"); assert!(readme.exists()) }"#,
                ),
                (
                    "apart/tests/by_a_library.rs",
                    r#"#[test] fn helped() { assert!(!kit::files::readme().contains("broken")) }"#,
                ),
                (
                    "apart/tests/by_git.rs",
                    r#"
use std::path::Path;
use std::process::{Command, Output};
fn git(dir: &Path, args: &[&str]) -> Output { Command::new("git").args(args).current_dir(dir).output().unwrap() }
#[test]
fn grepped() { assert_eq!(git(Path::new(env!("CARGO_MANIFEST_DIR")), &["grep", "--untracked", "-q", "broken", "--", ":/README.md"]).status.code(), Some(1)) }
"#,
                ),
            ],
        );
        let outside = seen.outside();
        assert!(
            outside
                .keys()
                .eq(&["by_a_library.rs", "by_git.rs", "by_its_own_library.rs"]),
            "{outside:?}"
        );
        assert_eq!(
            outside["by_a_library.rs"],
            "tools/src/files.rs:1 names ../README.md"
        );
        assert_eq!(
            seen.reading_what_a_build_script_wrote(),
            ["beside_a_build_script.rs", "by_a_build_script.rs"]
        );
    }

    #[test]
    fn a_script_that_leads_outside_leads_only_the_tests_that_reach_it() {
        let runs = |script: &str| {
            format!(
                r#"#[test] fn runs() {{ assert!(std::process::Command::new("sh").arg(concat!(env!("CARGO_MANIFEST_DIR"), "/{script}")).current_dir("/").status().unwrap().success()) }}"#
            )
        };
        let seen = SeenByName::among(
            &[("apart", "kit = { path = \"../kit\" }\n"), ("kit", "")],
            &[
                (
                    "kit/src/lib.rs",
                    r#"pub fn leads() -> bool { std::process::Command::new("sh").arg("leads.sh").status().unwrap().success() }"#,
                ),
                ("apart/src/lib.rs", ""),
                (
                    "apart/leads.sh",
                    "! grep -q broken \"$(dirname \"$0\")/../README.md\"\n",
                ),
                ("apart/first.sh", "sh \"$(dirname \"$0\")/leads.sh\"\n"),
                ("apart/tests/names_it.rs", &runs("leads.sh")),
                ("apart/tests/by_a_script.rs", &runs("first.sh")),
                (
                    "apart/tests/by_a_library.rs",
                    "#[test]\nfn helped() { assert!(kit::leads()) }\n",
                ),
                (
                    "apart/tests/by_its_folder.rs",
                    r#"#[test] fn listed() { for found in std::fs::read_dir(".").unwrap() { let found = found.unwrap().path(); if found.extension().is_some_and(|of| of == "sh") { assert!(std::process::Command::new("sh").arg(found).status().unwrap().success()) } } }"#,
                ),
                (
                    "apart/tests/by_nobody.rs",
                    r#"#[test] fn unnamed() { assert!(!std::fs::read_to_string("src/lib.rs").unwrap().is_empty()) }"#,
                ),
            ],
        );
        let outside = seen.outside();
        assert!(
            outside.keys().eq(&[
                "by_a_library.rs",
                "by_a_script.rs",
                "by_its_folder.rs",
                "names_it.rs"
            ]),
            "{outside:?}"
        );
    }
}
