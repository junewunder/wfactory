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
    let libraries: BTreeSet<String> = renamed
        .filter_map(|needed| needed.renamed.clone())
        .chain(built.parts.iter().map(|part| part.name.clone()))
        .collect();
    let reader = Reader {
        workspace,
        parts: &built.parts,
        written: &built.written_by_build_scripts,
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
    scripts: Vec<&'a PathBuf>,
    own: BTreeMap<PathBuf, Result<Read, Unread>>,
    linked: BTreeMap<PathBuf, Result<Vec<Read>, Unread>>,
}

impl Reader<'_> {
    fn sees(&self, test: &Executable, compiled: &[PathBuf]) -> Result<Sees, Unread> {
        let place = self.place(test.package());
        if let Some(why) = self.way_out_of_a_script(test.package(), &place)? {
            return Ok(Sees::Outside(why));
        }
        let mut own = Vec::new();
        for path in compiled {
            own.extend(self.own.get(path).map(Result::as_ref).transpose()?);
        }
        let mut written = self.written_for(&test.manifest, own.iter().copied())?;
        let mut linked = Vec::new();
        for part in self.linked_into(test, &own)? {
            let sources = self.sources_of(part)?;
            written.extend(self.written_for(&part.manifest, sources)?);
            let is_of_the_same_package = part.manifest == test.manifest;
            linked.extend(sources.iter().map(|read| (read, is_of_the_same_package)));
        }
        let way_out = self.way_out(&own, &linked, &place);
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
        let helpers: BTreeSet<&String> = all()
            .flat_map(|read| &read.source.helpers_to_start_in)
            .collect();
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
        let handed_out = || {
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
        };
        let named = named.or_else(taken).or_else(handed_out)?;
        Some(format!("{start} that may be of the checkout: {named}"))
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
            root: PathBuf::from("/checkout"),
            target_folder: PathBuf::from("/checkout/target"),
            needs: BTreeMap::new(),
        };
        let reader = Reader {
            workspace: &workspace,
            parts: &[],
            written: &BTreeMap::new(),
            scripts: Vec::new(),
            own: BTreeMap::new(),
            linked: BTreeMap::new(),
        };
        let read = Read {
            path: workspace.root.join("crates/door/tests/opens.rs"),
            source: Source::of_a_test(test, &BTreeSet::new()),
        };
        let place = reader.place(&workspace.root.join("crates/door"));
        let library = Read {
            path: workspace.root.join("crates/library/src/lib.rs"),
            source: Source::of_a_linked_part(library, &BTreeSet::new()),
        };
        reader.way_out(&[&read], &[(&library, is_of_the_same_package)], &place)
    }

    #[test]
    fn a_folder_named_in_one_file_and_started_in_by_another_is_found() {
        const GIT: &str = r#"pub fn git(dir: &Path) { Command::new("git").current_dir(dir); }"#;
        let grep = |folder: &str| format!("{GIT} fn a() {{ git({folder}); }}");
        let package =
            r#"pub fn package() -> &'static Path { Path::new(env!("CARGO_MANIFEST_DIR")) }"#;
        let here = "pub fn here() -> PathBuf { std::env::current_dir().unwrap() }";
        let named = r#"fn a() { git(Path::new(env!("CARGO_MANIFEST_DIR"))); }"#;
        for (test, library, is_of_the_same_package) in [
            (grep("door::package()"), package, true),
            (grep("&kit::here()"), here, false),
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
}
