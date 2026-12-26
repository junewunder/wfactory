use std::collections::BTreeSet;
use std::path::Path;

use crate::arguments::{self, Arguments, Takes};
use crate::commands::{self, Call, Known, Where};
use crate::files::Files;
use crate::judge::Index;
use crate::sources::{self, Found, Runner};
use crate::{Named, git, paths, whose};

pub struct References {
    files: Files,
    tracked: Vec<String>,
    submodules: BTreeSet<String>,
    found: Found,
    cargo: Option<BTreeSet<String>>,
}

enum Package<'a> {
    At(&'a str),
    Missing,
    Ambiguous,
}

impl<'a> Package<'a> {
    fn select(mut directories: impl Iterator<Item = &'a String>) -> Self {
        match (directories.next(), directories.next()) {
            (None, _) => Self::Missing,
            (Some(directory), None) => Self::At(directory),
            _ => Self::Ambiguous,
        }
    }
}

struct IncludingMissing<'a> {
    index: Index<'a>,
    checkout: &'a References,
}

impl Known for IncludingMissing<'_> {
    fn has(&self, call: &Call) -> bool {
        call.runner != Runner::Cargo || self.index.has(call)
    }

    fn takes_arguments(&self, call: &Call) -> bool {
        !self.index.has(call) || self.index.takes_arguments(call)
    }

    fn package(&self, manager: &str, from: Option<&str>, name: &str) -> Where {
        match self.checkout.directory_of_package(name, manager, from) {
            Package::At(directory) => Where::Here(directory.to_owned()),
            Package::Ambiguous => Where::Everywhere,
            Package::Missing => Where::Package(name.to_owned()),
        }
    }
}

impl References {
    pub fn of(folder: &Path) -> anyhow::Result<Self> {
        let files = Files::of(
            folder,
            &Named {
                include: vec![String::from(".")],
                ..Named::default()
            },
        )?;
        let index = git::answer(files.top(), &["ls-files", "--stage", "-z"])?;
        let mut tracked = Vec::new();
        let mut submodules = BTreeSet::new();
        for entry in String::from_utf8_lossy(&index).split_terminator('\0') {
            let Some((metadata, path)) = entry.split_once('\t') else {
                continue;
            };
            if metadata.starts_with("160000 ") {
                submodules.insert(path.to_owned());
            }
            tracked.push(path.to_owned());
        }
        let found = sources::read(&files);
        let cargo = cargo_packages(&files);
        Ok(References {
            files,
            tracked,
            submodules,
            found,
            cargo,
        })
    }

    pub fn tracked(&self) -> impl Iterator<Item = &str> {
        self.tracked.iter().map(String::as_str)
    }

    fn in_checkout(&self, name: &str, folder: bool) -> Option<()> {
        if name.is_empty() {
            return Some(());
        }
        if name.contains('{')
            || whose::installed_or_built(name, paths::TOP).is_some()
            || name.split('/').any(|part| matches!(part, ".venv" | "venv"))
            || paths::upward(name).any(|at| self.submodules.contains(at))
        {
            return None;
        }
        if !self.files.has(name) {
            let path = if folder { &format!("{name}/") } else { name };
            if git::ignored(self.files.top(), path)? {
                return None;
            }
        }
        Some(())
    }

    pub fn has_path(&self, path: &Path, folder: bool) -> Option<bool> {
        let name = paths::joined(paths::TOP, path.to_str()?)?;
        self.in_checkout(&name, folder)?;
        match self.files.top().join(&name).metadata() {
            Ok(metadata) => {
                self.files.real(&name)?;
                Some(if folder {
                    metadata.is_dir()
                } else {
                    metadata.is_file()
                })
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                Some(false)
            }
            Err(_) => None,
        }
    }

    pub fn verify(&self, words: &[String]) -> Option<Vec<String>> {
        if words.iter().any(|word| {
            word.contains([
                '$', '`', '|', '&', ';', '<', '>', '(', ')', '\n', '*', '?', '[', '{',
            ])
        }) {
            return None;
        }
        let known = IncludingMissing {
            index: Index::of(&self.found.entries),
            checkout: self,
        };
        let reading = commands::read_words(words, Some(paths::TOP), &known);
        let [ran] = reading.ran.as_slice() else {
            return None;
        };
        let (program, rest) = ran.words.split_first()?;
        if program == "cargo" {
            let given = Arguments::of(program, rest);
            let mut named = ["-p", "--package", "--exclude"]
                .into_iter()
                .flat_map(|flag| given.options.every_value(flag))
                .peekable();
            if named.peek().is_some() {
                if reading
                    .calls
                    .iter()
                    .any(|call| call.runner == Runner::Cargo)
                {
                    return None;
                }
                let cargo = self.cargo.as_ref()?;
                let mut findings = Vec::new();
                for spec in named {
                    let name = cargo_name(spec, &self.files)?;
                    if !cargo.contains(&name) {
                        if !self.submodules.is_empty() {
                            return None;
                        }
                        findings.push(format!("no Cargo package {name:?} in the checkout"));
                    }
                }
                return Some(findings);
            }
        }
        if reading.calls.is_empty() {
            let file = script_file(program, rest)?;
            return self.script(ran.directory.as_deref()?, program, file);
        }
        let mut findings = Vec::new();
        for mut call in reading.calls {
            let searches_upward = matches!(call.at, Where::Upward(_));
            match &call.at {
                Where::Package(name) => {
                    findings.push(format!("no package {name:?} in the checkout"));
                    continue;
                }
                Where::Upward(directory) | Where::Here(directory)
                    if !self.has_path(Path::new(directory), true)? =>
                {
                    findings.push(format!("no folder {directory:?} in the checkout"));
                    continue;
                }
                Where::Upward(directory)
                    if matches!(call.runner, Runner::Package | Runner::Just) =>
                {
                    let nearest = paths::upward(directory).find(|at| {
                        call.runner
                            .file_names()
                            .iter()
                            .any(|name| self.files.has(&paths::inside(at, name)))
                    });
                    call.at = Where::Here(nearest.unwrap_or(directory).to_owned());
                }
                Where::Everywhere => return None,
                _ => {}
            }
            if known.index.has(&call) {
                continue;
            }
            if call.runner == Runner::Package
                && matches!(
                    paths::unversioned(paths::file_name(program)),
                    "npm" | "pnpm"
                )
                && rest
                    .iter()
                    .take_while(|word| *word != "--")
                    .any(|word| matches!(word.as_str(), "--if-present" | "--if-present=true"))
            {
                return None;
            }
            if call.may_run_program {
                let file = call.name.as_deref()?;
                if !is_program_path(program, file) {
                    return None;
                }
                let directory = match &call.at {
                    _ if searches_upward => ran.directory.as_deref()?,
                    Where::Here(directory) => directory,
                    _ => return None,
                };
                findings.extend(self.script(directory, program, file)?);
            } else {
                findings.push(self.missing(&call)?);
            }
        }
        Some(findings)
    }

    fn directory_of_package(&self, name: &str, program: &str, from: Option<&str>) -> Package<'_> {
        let packages = &self.found.packages;
        if name.starts_with(['!', '^']) || name.contains("...") {
            return Package::Ambiguous;
        }
        let path = if let Some(from) = from
            && (name.starts_with('.') || program == "npm")
        {
            let Some(path) = paths::joined(from, name) else {
                return Package::Ambiguous;
            };
            Some(path)
        } else {
            None
        };
        let exact = Package::select(packages.iter().filter_map(|(directory, package)| {
            (package.as_deref() == Some(name) || path.as_ref() == Some(directory))
                .then_some(directory)
        }));
        if program == "npm"
            && let Some(path) = &path
            && packages
                .keys()
                .any(|dir| dir != path && Path::new(dir).starts_with(path))
        {
            return Package::Ambiguous;
        }
        if !matches!(exact, Package::Missing) {
            return exact;
        }
        if let Some(path) = &path
            && self.in_checkout(path, true).is_none()
        {
            return Package::Ambiguous;
        }
        if !name.starts_with('.') && !self.submodules.is_empty()
            || self
                .found
                .not_read
                .iter()
                .any(|item| paths::file_name(&item.file) == "package.json")
        {
            return Package::Ambiguous;
        }
        if program == "pnpm" && !name.contains('/') {
            return Package::select(packages.iter().filter_map(|(directory, package)| {
                let (_, short) = package.as_deref()?.strip_prefix('@')?.split_once('/')?;
                (short == name).then_some(directory)
            }));
        }
        Package::Missing
    }

    fn script(&self, directory: &str, program: &str, file: &str) -> Option<Vec<String>> {
        let path = paths::joined(directory, file)?;
        let runner = paths::file_name(program);
        self.in_checkout(&path, false)?;
        let on_disk = self.files.top().join(&path);
        if on_disk.is_file() {
            self.files.real(&path)?;
            return Some(Vec::new());
        }
        if on_disk.is_dir() && commands::PYTHONS.contains(&runner) {
            let main = paths::inside(&self.files.real(&path)?, "__main__.py");
            return self.script_candidate(&main).then(Vec::new);
        }
        let extensions: &[&str] = match runner {
            "node" => &["js", "json", "node"],
            "tsx" | "ts-node" | "bun" => &["ts", "tsx", "js", "jsx"],
            _ => &[],
        };
        if !extensions.is_empty() {
            if on_disk.is_dir() {
                let directory = self.files.real(&path)?;
                return self.directory_entry(&directory, extensions)?.then(Vec::new);
            }
            if self.completed_script(&path, extensions) {
                return Some(Vec::new());
            }
            if !file.contains(['/', '.']) || runner != "node" && on_disk.extension().is_none() {
                return None;
            }
        }
        if path.is_empty() {
            return None;
        }
        Some(vec![format!("no script file {file:?} in the checkout")])
    }

    fn script_candidate(&self, path: &str) -> bool {
        self.files.has(path)
            && self.files.top().join(path).is_file()
            && self
                .files
                .real(path)
                .is_some_and(|real| self.files.has(&real))
    }

    fn completed_script(&self, path: &str, extensions: &[&str]) -> bool {
        extensions
            .iter()
            .any(|extension| self.script_candidate(&format!("{path}.{extension}")))
    }

    fn directory_entry(&self, directory: &str, extensions: &[&str]) -> Option<bool> {
        let index =
            |folder: &str| self.completed_script(&paths::inside(folder, "index"), extensions);
        let manifest = paths::inside(directory, "package.json");
        if let Some(text) = self.files.text(&manifest).ok()? {
            let package: serde_json::Value = serde_json::from_str(&text).ok()?;
            if let Some(main) = package.as_object()?.get("main") {
                let path = paths::joined(directory, main.as_str()?)?;
                if self.script_candidate(&path)
                    || self.completed_script(&path, extensions)
                    || index(&path)
                {
                    return Some(true);
                }
            }
        }
        Some(index(directory))
    }

    fn missing(&self, call: &Call) -> Option<String> {
        let name = call.name.as_deref()?;
        let kind = match call.runner {
            Runner::Package => "package script",
            Runner::Just => "just recipe",
            Runner::Make => "make target",
            _ => return None,
        };
        let files = call.runner.file_names();
        let file = match &call.at {
            Where::Here(directory) | Where::Upward(directory) => {
                let mut candidates = files.iter().map(|name| paths::inside(directory, name));
                let Some(file) = candidates.find(|path| self.files.has(path)) else {
                    return Some(format!(
                        "no {kind} {name:?} in {:?}",
                        paths::shown(directory)
                    ));
                };
                file
            }
            Where::File(path) if !self.files.has(path) => {
                self.in_checkout(path, false)?;
                return Some(format!("no file {path:?} in the checkout"));
            }
            Where::File(path) if files.contains(&paths::file_name(path)) => path.clone(),
            _ => return None,
        };
        if self.found.might_supply(&file, name) {
            return None;
        }
        let likely = self
            .found
            .entries
            .iter()
            .filter(|entry| entry.file == file)
            .map(|entry| &entry.declared.name)
            .filter(|candidate| candidate.starts_with(name) || name.starts_with(candidate.as_str()))
            .min_by_key(|candidate| candidate.len().abs_diff(name.len()));
        let mut message = format!("no {kind} {name:?} in {file:?}");
        if let Some(likely) = likely {
            message.push_str(&format!(". Did you mean {likely:?}?"));
        }
        Some(message)
    }
}

fn cargo_packages(files: &Files) -> Option<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for file in files
        .names()
        .filter(|file| matches!(paths::file_name(file), "Cargo.toml" | "Cargo.lock"))
    {
        let text = files.text(file).ok()??;
        let manifest = sources::toml_table(&text).ok()?;
        if paths::file_name(file) == "Cargo.lock" {
            let Some(packages) = manifest.get("package") else {
                continue;
            };
            for package in packages.as_array()? {
                names.insert(package.get("name")?.as_str()?.to_owned());
            }
            continue;
        }
        let targets = manifest
            .get("target")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flat_map(|table| table.values())
            .filter_map(toml::Value::as_table);
        let workspace = manifest.get("workspace").and_then(toml::Value::as_table);
        for table in std::iter::once(&manifest).chain(workspace).chain(targets) {
            for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
                if let Some(deps) = table.get(key) {
                    for (alias, dep) in deps.as_table()? {
                        let name = dep
                            .get("package")
                            .and_then(toml::Value::as_str)
                            .unwrap_or(alias);
                        names.insert(name.to_owned());
                    }
                }
            }
        }
        if let Some(package) = manifest.get("package") {
            names.insert(package.get("name")?.as_str()?.to_owned());
        }
    }
    Some(names)
}

fn cargo_name(spec: &str, files: &Files) -> Option<String> {
    let name = if spec.contains("://") {
        let (source, fragment) = spec.split_once('#').unwrap_or((spec, ""));
        if fragment.is_empty() || fragment.starts_with(|c: char| c.is_ascii_digit()) {
            let path = Path::new(source.strip_prefix("path+file://")?);
            let directory = path.strip_prefix(files.top()).ok()?.to_str()?;
            let file = paths::inside(directory, "Cargo.toml");
            if !files.has(&file) {
                return None;
            }
            let manifest = sources::toml_table(&files.text(&file).ok()??).ok()?;
            return Some(manifest.get("package")?.get("name")?.as_str()?.to_owned());
        }
        fragment
    } else {
        spec
    };
    let name = name.split(['@', ':']).next()?;
    (!name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_')))
    .then(|| name.to_owned())
}

fn is_program_path(manager: &str, file: &str) -> bool {
    if file.starts_with('@') || file.contains("://") {
        return false;
    }
    file.contains('/')
        || manager == "bun"
            && matches!(
                file.rsplit_once('.'),
                Some((
                    _,
                    "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts"
                ))
            )
}

fn script_file<'a>(program: &'a str, rest: &'a [String]) -> Option<&'a str> {
    if program.contains('/') && !program.starts_with('/') {
        return Some(program);
    }
    let name = paths::file_name(program);
    let (options, after) = arguments::leading(rest, Takes::by(name));
    let file_options: &[&str] = match name {
        _ if commands::SHELLS.contains(&name) => &[
            "-e",
            "-n",
            "-u",
            "-x",
            "-v",
            "-o",
            "-O",
            "--norc",
            "--noprofile",
        ],
        _ if commands::PYTHONS.contains(&name) => &[
            "-u", "-B", "-E", "-I", "-O", "-s", "-S", "-W", "-X", "-v", "-q",
        ],
        "node" | "tsx" | "ts-node" => &[
            "-r",
            "--require",
            "--import",
            "--loader",
            "--experimental-loader",
            "--env-file",
            "--env-file-if-exists",
            "--enable-source-maps",
            "--no-warnings",
            "--test",
            "--watch",
            "-c",
            "--check",
            "--tsconfig",
        ],
        "ruby" => &["-c", "-I", "-r", "-w"],
        "perl" => &["-c", "-I", "-M", "-w"],
        "php" => &["-c", "-d", "-f", "-l"],
        "deno" | "source" | "." => &[],
        _ => return None,
    };
    if !options.only(file_options) {
        return None;
    }
    let file = match (name, after) {
        ("deno", [run, file, ..]) if run == "run" && !file.starts_with('-') => file,
        ("deno", _) => return None,
        ("tsx", [watch, ..]) if watch == "watch" => return None,
        _ => after.first()?,
    };
    (file != "-" && !file.contains("://")).then_some(file)
}
