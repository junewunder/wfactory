use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::Path;

use serde_json::Value;

use super::imports::Language;

const CARGO: &str = "Cargo.lock";
const NPM: &str = "package-lock.json";
const PNPM: &str = "pnpm-lock.yaml";
const UV: &str = "uv.lock";
const UV_ROOT_WITH_NO_NAME: &str = "";
const NPM_FOLDER: &str = "node_modules/";
const PNPM_TABLES: [&str; 3] = ["dependencies", "devDependencies", "optionalDependencies"];
const NPM_TABLES: [&str; 4] = [
    "dependencies",
    "devDependencies",
    "optionalDependencies",
    "peerDependencies",
];

pub fn files_of(language: Language) -> &'static [&'static str] {
    match language {
        Language::Rust => &[CARGO],
        Language::JavaScript => &[NPM, PNPM],
        Language::Python => &[UV],
    }
}

pub struct Importer<'i> {
    pub folder: &'i Path,
    pub package: Option<String>,
    pub asks_for_it: bool,
}

pub struct Lock {
    language: Language,
    packages: Vec<(String, String)>,
    used: Used,
}

enum Used {
    ByPackage(BTreeMap<String, Vec<(String, Option<String>)>>),
    ByFolder(BTreeMap<String, Vec<(String, String)>>),
}

impl Lock {
    pub fn read(file: &Path, text: &str) -> Option<Lock> {
        match file.file_name().and_then(OsStr::to_str)? {
            CARGO => of_named_packages(Language::Rust, &toml::from_str(text).ok()?),
            UV => of_named_packages(Language::Python, &toml::from_str(text).ok()?),
            NPM => Some(of_npm(&serde_json::from_str(text).ok()?)),
            PNPM => Some(of_pnpm(text)),
            _ => None,
        }
    }

    pub fn is_one(file: &Path) -> bool {
        let name = file.file_name().and_then(OsStr::to_str);
        name.is_some_and(|name| [CARGO, NPM, PNPM, UV].contains(&name))
    }

    pub fn every_version_of(&self, name: &str) -> Vec<String> {
        let name = self.same_name(name);
        let mut versions: Vec<String> = self
            .packages
            .iter()
            .filter(|(its, _)| *its == name)
            .map(|(_, version)| version.clone())
            .collect();
        versions.sort();
        versions.dedup();
        versions
    }

    pub fn versions_for(&self, nearest_first: &[Importer<'_>], name: &str) -> Vec<String> {
        let may_import_from = match self.language {
            Language::Rust => {
                let its_crate = nearest_first.iter().position(|it| it.package.is_some());
                its_crate.map_or(&[][..], |at| &nearest_first[at..=at])
            }
            Language::JavaScript | Language::Python => nearest_first,
        };
        for importer in may_import_from {
            let versions = self.versions_named_by(importer, name).unwrap_or_default();
            if !versions.is_empty() {
                return versions;
            }
            if importer.asks_for_it {
                break;
            }
        }
        let is_listed = |importer| self.versions_named_by(importer, name).is_some();
        if may_import_from.iter().any(is_listed) {
            Vec::new()
        } else {
            self.every_version_of(name)
        }
    }

    fn versions_named_by(&self, importer: &Importer<'_>, name: &str) -> Option<Vec<String>> {
        let wanted = self.same_name(name);
        match &self.used {
            Used::ByPackage(used) => {
                let is_the_root = importer.folder == Path::new("");
                let package = importer
                    .package
                    .as_deref()
                    .or(is_the_root.then_some(UV_ROOT_WITH_NO_NAME))?;
                let versions = used
                    .get(package)?
                    .iter()
                    .filter(|(its, _)| *its == wanted)
                    .flat_map(|(_, version)| match version {
                        Some(version) => vec![version.clone()],
                        None => self.every_version_of(name),
                    });
                Some(versions.collect())
            }
            Used::ByFolder(used) => {
                let used = used.get(importer.folder.to_str()?)?.iter();
                let its = used.filter(|(its, _)| *its == wanted);
                Some(its.map(|(_, version)| version.clone()).collect())
            }
        }
    }

    fn same_name(&self, name: &str) -> String {
        self.language.same_name(name)
    }
}

fn of_named_packages(language: Language, lock: &Value) -> Option<Lock> {
    let same = |name: &str| language.same_name(name);
    let mut packages = Vec::new();
    let mut used: BTreeMap<String, Vec<(String, Option<String>)>> = BTreeMap::new();
    for package in lock["package"].as_array()? {
        let Some(name) = package["name"].as_str().map(same) else {
            continue;
        };
        if let Some(version) = package["version"].as_str() {
            packages.push((name.clone(), version.to_owned()));
        }
        if package["source"].is_string() || !package["source"]["registry"].is_null() {
            continue;
        }
        let of_groups = ["optional-dependencies", "dev-dependencies"]
            .into_iter()
            .filter_map(|groups| package[groups].as_object())
            .flat_map(|groups| groups.values());
        let uses = [&package["dependencies"]]
            .into_iter()
            .chain(of_groups)
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|used| used_by_a_package(language, used));
        used.entry(name).or_default().extend(uses);
    }
    if let Some(groups) = lock["manifest"]["dependency-groups"].as_object() {
        let uses = groups
            .values()
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|used| used_by_a_package(language, used));
        used.insert(UV_ROOT_WITH_NO_NAME.to_owned(), uses.collect());
    }
    Some(Lock {
        language,
        packages,
        used: Used::ByPackage(used),
    })
}

fn used_by_a_package(language: Language, used: &Value) -> Option<(String, Option<String>)> {
    match used.as_str() {
        Some(words) => {
            let mut words = words.split(' ');
            let name = language.same_name(words.next()?);
            Some((name, words.next().map(str::to_owned)))
        }
        None => Some((
            language.same_name(used["name"].as_str()?),
            used["version"].as_str().map(str::to_owned),
        )),
    }
}

fn of_npm(lock: &Value) -> Lock {
    let mut packages = Vec::new();
    let mut installed: BTreeMap<(String, String), String> = BTreeMap::new();
    let held = |table: &str| lock[table].as_object().into_iter().flatten();
    for (place, package) in held("packages") {
        let Some((folder, name)) = place.rsplit_once(NPM_FOLDER) else {
            continue;
        };
        let linked = package["resolved"]
            .as_str()
            .filter(|_| package["link"] == true);
        let package = linked.map_or(package, |to| &lock["packages"][to]);
        let Some(version) = package["version"].as_str() else {
            continue;
        };
        packages.push((name.to_owned(), version.to_owned()));
        let folder = folder.trim_end_matches('/').to_owned();
        installed.insert((folder, name.to_owned()), version.to_owned());
    }
    let nearest = |importer: &str, name: &str| {
        Path::new(importer).ancestors().find_map(|folder| {
            let place = (folder.to_str()?.to_owned(), name.to_owned());
            installed.get(&place).cloned()
        })
    };
    let used = held("packages")
        .filter(|(place, _)| !place.contains(NPM_FOLDER))
        .map(|(folder, importer)| {
            let asked_for = NPM_TABLES
                .iter()
                .filter_map(|table| importer[*table].as_object())
                .flat_map(|table| table.keys())
                .filter_map(|name| Some((name.clone(), nearest(folder, name)?)));
            (folder.clone(), asked_for.collect())
        })
        .collect();
    if packages.is_empty() {
        let of_version_1 = held("dependencies").filter_map(|(name, package)| {
            Some((name.clone(), package["version"].as_str()?.to_owned()))
        });
        packages.extend(of_version_1);
    }
    Lock {
        language: Language::JavaScript,
        packages,
        used: Used::ByFolder(used),
    }
}

fn of_pnpm(text: &str) -> Lock {
    let mut packages = Vec::new();
    let mut used: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut above: Vec<(usize, String)> = Vec::new();
    for line in text.lines() {
        let said = line.trim_start();
        let Some((key, value)) = key_and_value(said) else {
            continue;
        };
        let indent = line.len() - said.len();
        above.retain(|(its, _)| *its < indent);
        above.push((indent, key.to_owned()));
        let keys: Vec<&str> = above.iter().map(|(_, key)| key.as_str()).collect();
        if let ["packages", package] = keys[..] {
            packages.extend(package_of_pnpm(package));
            continue;
        }
        if let ["importers", folder] = keys[..] {
            used.entry(folder_of_pnpm(folder)).or_default();
            continue;
        }
        let (folder, below) = match &keys[..] {
            ["importers", folder, below @ ..] => (*folder, below),
            below => (".", below),
        };
        let name = match below {
            [table, name] | [table, name, "version"] if PNPM_TABLES.contains(table) => name,
            _ => continue,
        };
        if !value.is_empty() {
            let version = value.to_owned();
            used.entry(folder_of_pnpm(folder))
                .or_default()
                .push(((*name).to_owned(), version));
        }
    }
    Lock {
        language: Language::JavaScript,
        packages,
        used: Used::ByFolder(used),
    }
}

fn folder_of_pnpm(importer: &str) -> String {
    let folder = if importer == "." { "" } else { importer };
    folder.to_owned()
}

fn key_and_value(said: &str) -> Option<(&str, &str)> {
    if said.starts_with(['#', '-']) {
        return None;
    }
    let (key, value) = match said.trim_end().strip_suffix(':') {
        Some(key) => (key, ""),
        None => said.trim_end().split_once(": ")?,
    };
    let plain = |text| str::trim_matches(text, ['\'', '"']);
    Some((plain(key), plain(value)))
}

fn package_of_pnpm(key: &str) -> Option<(String, String)> {
    let key = key.trim_start_matches('/');
    let ends_in_the_name = key.starts_with('@').then(|| key.find('/')).flatten();
    let rest_from = ends_in_the_name.map_or(0, |slash| slash + 1);
    let name_ends = rest_from + key[rest_from..].find(['@', '/'])?;
    Some((key[..name_ends].to_owned(), key[name_ends + 1..].to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn versions(file: &str, text: &str, folder: &str, package: &str, name: &str) -> Vec<String> {
        let lock = Lock::read(Path::new(file), text).unwrap();
        let importers: Vec<Importer<'_>> = Path::new(folder)
            .ancestors()
            .map(|its| Importer {
                folder: its,
                package: (its == Path::new(folder)).then(|| package.to_owned()),
                asks_for_it: false,
            })
            .collect();
        lock.versions_for(&importers, name)
    }

    #[test]
    fn each_lock_file_tells_the_version_of_the_package_that_imports() {
        let cargo = "[[package]]\nname = \"a\"\nversion = \"0.1.0\"\ndependencies = [\"byte-streams 1.4.0\"]\n[[package]]\nname = \"b\"\nversion = \"0.1.0\"\ndependencies = [\"byte-streams 2.0.0 (registry+x)\", \"one\"]\n[[package]]\nname = \"byte-streams\"\nversion = \"1.4.0\"\nsource = \"x\"\n[[package]]\nname = \"byte-streams\"\nversion = \"2.0.0\"\nsource = \"x\"\n[[package]]\nname = \"one\"\nversion = \"3.0.0\"\nsource = \"x\"";
        let uv = "[[package]]\nname = \"a\"\nversion = \"0.1.0\"\nsource = { editable = \"a\" }\ndependencies = [{ name = \"byte-streams\", version = \"1.4.0\", source = { registry = \"x\" } }]\n[[package]]\nname = \"b\"\nsource = { virtual = \"b\" }\n[package.dev-dependencies]\ndev = [{ name = \"byte-streams\", version = \"2.0.0\" }, { name = \"one\" }]\n[[package]]\nname = \"byte-streams\"\nversion = \"1.4.0\"\nsource = { registry = \"x\" }\n[[package]]\nname = \"byte-streams\"\nversion = \"2.0.0\"\nsource = { registry = \"x\" }\n[[package]]\nname = \"one\"\nversion = \"3.0.0\"\nsource = { registry = \"x\" }";
        let npm = r#"{"lockfileVersion": 3, "packages": {
            "": {"name": "top", "dependencies": {"byte-streams": "1", "local": "5"}},
            "b": {"version": "0.1.0", "dependencies": {"byte-streams": "2"}, "devDependencies": {"one": "3"}}, "local": {"version": "5.0.0"},
            "node_modules/byte-streams": {"version": "1.4.0"},
            "b/node_modules/byte-streams": {"version": "2.0.0"},
            "node_modules/one": {"version": "3.0.0"},
            "node_modules/local": {"resolved": "local", "link": true}}}"#;
        let pnpm_9 = "lockfileVersion: '9.0'\n\nimporters:\n\n  .: {}\n\n  a:\n    dependencies:\n      byte-streams:\n        specifier: ^1.0.0\n        version: 1.4.0(peer@1.0.0)\n\n  b:\n    devDependencies:\n      byte-streams:\n        specifier: ^2.0.0\n        version: 2.0.0\n      one:\n        specifier: ^3.0.0\n        version: 3.0.0\n\npackages:\n\n  byte-streams@1.4.0:\n    resolution: {integrity: x}\n\n  byte-streams@2.0.0:\n    resolution: {integrity: x}\n\n  one@3.0.0:\n    resolution: {integrity: x}\n";
        let pnpm_5 = "lockfileVersion: 5.4\nimporters:\n  a:\n    specifiers:\n      byte-streams: ^1.0.0\n    dependencies:\n      byte-streams: 1.4.0_peer@1.0.0\n  b:\n    dependencies:\n      byte-streams: 2.0.0\n      one: 3.0.0\npackages:\n  /byte-streams/1.4.0_peer@1.0.0:\n    dev: false\n  /byte-streams/2.0.0:\n    dev: false\n  /one/3.0.0:\n    dev: false\n";
        for (file, text) in [
            (CARGO, cargo),
            (UV, uv),
            (NPM, npm),
            (PNPM, pnpm_9),
            (PNPM, pnpm_5),
        ] {
            let of = |package, name| versions(file, text, package, package, name).join(" ");
            assert!(of("a", "byte-streams").starts_with("1.4.0"), "{text}");
            assert_eq!(of("b", "byte-streams"), "2.0.0", "{text}");
            assert_eq!(of("b", "one"), "3.0.0", "{text}");
            assert_eq!(of("a", "none"), "", "{text}");
            assert_eq!(of("a", "one"), "", "only b has it: {text}");
        }
        assert_eq!(
            versions(NPM, npm, "b/src/deep", "", "byte-streams"),
            ["2.0.0"]
        );
        assert_eq!(versions(NPM, npm, "a", "", "local"), ["5.0.0"]);
        assert_eq!(
            versions(CARGO, cargo, "", "c", "byte_streams"),
            ["1.4.0", "2.0.0"]
        );
        let npm_1 = r#"{"lockfileVersion": 1, "dependencies": {"one": {"version": "3.0.0"}}}"#;
        assert_eq!(versions(NPM, npm_1, "", "", "one"), ["3.0.0"]);
    }

    #[test]
    fn a_pnpm_package_is_named_with_its_scope_in_each_form() {
        for key in [
            "@s/n@1.0.0(@t/u@2.0.0)",
            "/@s/n@1.0.0",
            "/@s/n/1.0.0_@t+u@2.0.0",
        ] {
            let (name, version) = package_of_pnpm(key).unwrap();
            assert_eq!(name, "@s/n", "{key}");
            assert!(version.starts_with("1.0.0"), "{key}");
        }
    }
}
