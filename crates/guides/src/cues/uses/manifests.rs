use std::ffi::OsStr;
use std::path::Path;

use serde_json::Value;

use super::imports::Language;

const CARGO: &str = "Cargo.toml";
const NODE: &str = "package.json";
const PYTHON: &str = "pyproject.toml";
const CARGO_TABLES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];
const NODE_TABLES: [&str; 4] = [
    "dependencies",
    "devDependencies",
    "peerDependencies",
    "optionalDependencies",
];

pub fn language_of(file: &Path) -> Option<Language> {
    match file.file_name().and_then(OsStr::to_str)? {
        CARGO => Some(Language::Rust),
        NODE => Some(Language::JavaScript),
        PYTHON => Some(Language::Python),
        _ => None,
    }
}

pub fn file_of(language: Language) -> &'static str {
    match language {
        Language::Rust => CARGO,
        Language::JavaScript => NODE,
        Language::Python => PYTHON,
    }
}

fn read(language: Language, text: &str) -> Value {
    match language {
        Language::Rust | Language::Python => toml::from_str(text).ok(),
        Language::JavaScript => serde_json::from_str(text).ok(),
    }
    .unwrap_or_default()
}

pub fn name_in(language: Language, text: &str) -> Option<String> {
    let manifest = read(language, text);
    let name = match language {
        Language::Rust => &manifest["package"]["name"],
        Language::JavaScript => &manifest["name"],
        Language::Python => &manifest["project"]["name"],
    };
    name.as_str().map(|name| language.same_name(name))
}

pub fn asked_for_in(language: Language, text: &str) -> Vec<String> {
    let manifest = read(language, text);
    let names = match language {
        Language::Rust => {
            let of_targets = manifest["target"].as_object().into_iter().flatten();
            [&manifest, &manifest["workspace"]]
                .into_iter()
                .chain(of_targets.map(|(_, target)| target))
                .flat_map(|part| CARGO_TABLES.map(|table| part[table].as_object()))
                .flatten()
                .flatten()
                .flat_map(|(name, how)| [Some(name.as_str()), how["package"].as_str()])
                .flatten()
                .map(str::to_owned)
                .collect()
        }
        Language::JavaScript => NODE_TABLES
            .iter()
            .filter_map(|table| manifest[*table].as_object())
            .flat_map(|table| table.keys().cloned())
            .collect(),
        Language::Python => {
            let project = &manifest["project"];
            let grouped = [
                &project["optional-dependencies"],
                &manifest["dependency-groups"],
            ];
            let grouped = grouped
                .into_iter()
                .filter_map(Value::as_object)
                .flat_map(|groups| groups.values());
            [
                &project["dependencies"],
                &manifest["tool"]["uv"]["dev-dependencies"],
            ]
            .into_iter()
            .chain(grouped)
            .filter_map(Value::as_array)
            .flatten()
            .filter_map(|asked| python_name(asked.as_str()?))
            .collect::<Vec<_>>()
        }
    };
    names.iter().map(|name| language.same_name(name)).collect()
}

fn python_name(asked: &str) -> Option<String> {
    let name: String = asked
        .trim()
        .chars()
        .take_while(|it| it.is_ascii_alphanumeric() || matches!(it, '-' | '_' | '.'))
        .collect();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manifest_names_the_packages_of_each_of_its_tables() {
        for (language, text, name, asked_for) in [
            (
                Language::Rust,
                "[package]\nname = \"my-app\"\n[dependencies]\nbyte-streams = \"1\"\nold = { package = \"older\", version = \"1\" }\n[target.'cfg(unix)'.dev-dependencies]\nc = \"1\"\n[workspace.dependencies]\nd = \"1\"",
                Some("my_app"),
                vec!["byte_streams", "c", "d", "old", "older"],
            ),
            (
                Language::JavaScript,
                "{\"name\": \"app\", \"dependencies\": {\"@s/n\": \"1\"}, \"devDependencies\": {\"b\": \"1\"}}",
                Some("app"),
                vec!["@s/n", "b"],
            ),
            (
                Language::Python,
                "[project]\nname = \"My.App\"\ndependencies = [\"Byte_Streams[fast]>=1\"]\n[project.optional-dependencies]\nx = [\"b ; python_version > '3'\"]\n[dependency-groups]\ndev = [\"c\", { include-group = \"x\" }]",
                Some("my-app"),
                vec!["b", "byte-streams", "c"],
            ),
            (Language::Rust, "[dependencies\nhalf", None, vec![]),
        ] {
            assert_eq!(name_in(language, text).as_deref(), name, "{text}");
            let mut named = asked_for_in(language, text);
            named.sort();
            assert_eq!(named, asked_for, "{text}");
        }
    }
}
