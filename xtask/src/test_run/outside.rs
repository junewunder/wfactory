mod source;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::build::{Built, Executable, Part, Workspace};
use super::in_parallel;
use source::{Place, Source, finds_the_checkout};

const SCRIPTS: [&str; 3] = ["bash", "py", "sh"];

type Unread = String;

struct Read {
    path: PathBuf,
    source: Source,
}

pub fn read_by_tests(
    workspace: &Workspace,
    built: &Built,
    files: &[PathBuf],
) -> BTreeMap<PathBuf, String> {
    let compiled: Vec<Result<Vec<PathBuf>, Unread>> = built
        .tests
        .iter()
        .map(|test| compiled_into(&workspace.root, &test.path))
        .collect();
    let own = compiled.iter().flatten().flatten().cloned().collect();
    let parts = built.parts.iter().map(|part| part.source.clone()).collect();
    let renamed = workspace.needs.values().flatten();
    let libraries: BTreeSet<String> = renamed
        .filter_map(|needed| needed.renamed.clone())
        .chain(built.parts.iter().map(|part| part.name.clone()))
        .collect();
    let reader = Reader {
        workspace,
        parts: &built.parts,
        scripts: files.iter().filter(|file| is_script(file)).collect(),
        own: in_parallel(own, |path| {
            let source = Source::of_a_test(&read(path)?, &libraries);
            Ok(Read {
                path: path.clone(),
                source,
            })
        }),
        linked: in_parallel(parts, |top| read_from(top, &libraries)),
    };
    built
        .tests
        .iter()
        .zip(compiled)
        .filter_map(|(test, compiled)| {
            let why = compiled
                .and_then(|compiled| reader.way_out_of(test, &compiled))
                .unwrap_or_else(|unread| Some(format!("cannot tell what it reads: {unread}")))?;
            Some((test.path.clone(), why))
        })
        .collect()
}

struct Reader<'a> {
    workspace: &'a Workspace,
    parts: &'a [Part],
    scripts: Vec<&'a PathBuf>,
    own: BTreeMap<PathBuf, Result<Read, Unread>>,
    linked: BTreeMap<PathBuf, Result<Vec<Read>, Unread>>,
}

impl Reader<'_> {
    fn way_out_of(
        &self,
        test: &Executable,
        compiled: &[PathBuf],
    ) -> Result<Option<String>, Unread> {
        let place = self.place(test.package());
        if let Some(why) = self.way_out_of_a_script(test.package(), &place)? {
            return Ok(Some(why));
        }
        let mut own = Vec::new();
        for path in compiled {
            own.extend(self.own.get(path).map(Result::as_ref).transpose()?);
        }
        let linked = self.linked_into(test, &own)?;
        let of_the_test = own.iter().map(|read| (*read, true));
        let reach =
            of_the_test
                .chain(linked.iter().copied())
                .find_map(|(read, is_of_the_same_package)| {
                    let found = read.source.way_out_of(&place, is_of_the_same_package)?;
                    Some(self.told(&read.path, found.line, &found.how))
                });
        let starts_here = own.iter().any(|read| read.source.starts_a_program_here);
        let looks = || {
            linked.iter().filter(|_| starts_here).find_map(|(read, _)| {
                let looks = read.source.looks_around.as_ref()?;
                let told = self.told(&read.path, looks.line, &looks.how);
                Some(format!(
                    "starts a program and does not say where, and {told}"
                ))
            })
        };
        Ok(reach
            .or_else(|| self.way_up_through_a_helper(&own, &linked))
            .or_else(looks))
    }

    fn way_out_of_a_script(&self, package: &Path, place: &Place) -> Result<Option<String>, Unread> {
        for script in &self.scripts {
            if !script.starts_with(package) {
                continue;
            }
            for (at, line) in read(script)?.lines().enumerate() {
                let named = place
                    .left_by(line, true)
                    .or_else(|| finds_the_checkout(line).map(String::from));
                if let Some(named) = named {
                    return Ok(Some(self.told(script, at + 1, &format!("names {named}"))));
                }
            }
        }
        Ok(None)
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
                let helper = used_in(&read.source.names)?;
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
    ) -> Result<Vec<(&'a Read, bool)>, Unread> {
        let mut linked = Vec::new();
        let mut callers = own.to_vec();
        for program in self.parts.iter().filter(|part| {
            part.is_program && part.manifest == test.manifest && !test.programs.is_empty()
        }) {
            callers.extend(self.sources_of(program)?);
        }
        linked.extend(callers[own.len()..].iter().map(|read| (*read, true)));
        let mut seen = BTreeSet::new();
        let mut waiting = vec![(&test.manifest, callers)];
        while let Some((manifest, callers)) = waiting.pop() {
            for (library, called) in self.libraries_for(manifest) {
                let is_called = callers
                    .iter()
                    .any(|caller| caller.source.names.contains(&called));
                if is_called && seen.insert(&library.source) {
                    let sources: Vec<&Read> = self.sources_of(library)?.iter().collect();
                    let is_of_the_same_package = library.manifest == test.manifest;
                    linked.extend(sources.iter().map(|read| (*read, is_of_the_same_package)));
                    waiting.push((&library.manifest, sources));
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

    fn place(&self, package: &Path) -> Place {
        let within = package.strip_prefix(&self.workspace.root);
        Place(
            within
                .unwrap_or(package)
                .iter()
                .map(|part| part.to_string_lossy().into_owned())
                .collect(),
        )
    }

    fn told(&self, path: &Path, line: usize, how: &str) -> String {
        let path = path.strip_prefix(&self.workspace.root).unwrap_or(path);
        format!("{}:{line} {how}", path.display())
    }
}

fn read(path: &Path) -> Result<String, Unread> {
    std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn is_script(path: &Path) -> bool {
    match path.extension() {
        Some(extension) => SCRIPTS.iter().any(|script| extension == *script) && path.is_file(),
        None => std::fs::read(path).is_ok_and(|contents| contents.starts_with(b"#!")),
    }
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

fn read_from(top: &Path, libraries: &BTreeSet<String>) -> Result<Vec<Read>, Unread> {
    let mut found = Vec::new();
    let mut waiting = vec![top.to_path_buf()];
    while let Some(path) = waiting.pop() {
        let beside = path.parent().unwrap_or(Path::new("."));
        let names_its_folder = path == top || path.ends_with("mod.rs");
        let below = if names_its_folder {
            beside.to_path_buf()
        } else {
            path.with_extension("")
        };
        let text = read(&path)?;
        let source = Source::of_a_linked_part(&text, libraries);
        for module in &source.modules {
            let candidates = match &module.at {
                Some(at) => vec![beside.join(at)],
                None => vec![
                    below.join(format!("{}.rs", module.name)),
                    below.join(&module.name).join("mod.rs"),
                ],
            };
            let file = candidates.into_iter().find(|file| file.is_file());
            waiting.push(file.ok_or_else(|| {
                format!(
                    "{} names the module {}, whose file is not where such a file belongs",
                    path.display(),
                    module.name
                )
            })?);
        }
        found.push(Read { path, source });
    }
    Ok(found)
}
