use std::collections::BTreeSet;

use toml::{Table, Value};

use super::{Judged, Repo, file_name, found_once, is_a_placeholder, nothing_defines};
use crate::names::joined;

const XTASK: &str = "xtask";
const MANIFEST: &str = "Cargo.toml";
const CARGO_CONFIGS: [&str; 2] = [".cargo/config.toml", ".cargo/config"];

pub fn judge(args: &[&str], repo: &Repo<'_>) -> anyhow::Result<Option<Judged>> {
    let args = match args {
        [toolchain, rest @ ..] if toolchain.starts_with('+') => rest,
        _ => args,
    };
    let [XTASK, verb, ..] = args else {
        return Ok(None);
    };
    if verb.starts_with('-') || is_a_placeholder(verb) {
        return Ok(None);
    }
    let what = format!("the xtask verb {verb}");
    let folder = folder_of_xtask(repo)?;
    let sources = repo
        .files
        .iter()
        .filter_map(|file| file.to_str())
        .filter(|file| {
            folder.as_ref().is_some_and(|it| file.starts_with(it)) && file.ends_with(".rs")
        });
    for source in sources {
        if names_the_verb(&repo.text(source)?, verb) {
            return Ok(None);
        }
    }
    let mut once = Vec::new();
    for manifest in found_once(&repo.past.xtask_manifests, || manifests_it_had(repo))? {
        let sources = manifest.strip_suffix(MANIFEST).unwrap_or_default();
        if repo.history.ever_had(&pattern(verb), sources)? {
            once.push(manifest.clone());
        }
    }
    let Some(folder) = folder else {
        let removed = repo.removed_with(&what, &once)?;
        return Ok(Some(removed.unwrap_or_else(|| nothing_defines(&what))));
    };
    Ok(Some(if once.is_empty() {
        Judged::Unsure(format!("the sources in {folder} do not name {what}"))
    } else {
        Judged::Stale(format!(
            "the sources in {folder} no longer name {what}: name one that is there, or restore it"
        ))
    }))
}

#[derive(Default)]
struct Alias {
    package: Option<String>,
    manifest: Option<String>,
}

fn folder_of_xtask(repo: &Repo<'_>) -> anyhow::Result<Option<String>> {
    let alias = alias_here(repo)?;
    let named = alias.manifest.filter(|manifest| repo.has(manifest));
    let manifest = match named {
        Some(manifest) => Some(manifest),
        None => {
            let package = alias.package.unwrap_or_else(|| XTASK.to_owned());
            let mut found = None;
            for manifest in repo.named(|name| name == MANIFEST) {
                if package_in(&repo.text(manifest)?).as_ref() == Some(&package) {
                    found = Some(manifest.to_owned());
                    break;
                }
            }
            found
        }
    };
    Ok(manifest
        .and_then(|manifest| manifest.strip_suffix(MANIFEST).map(str::to_owned))
        .filter(|folder| !folder.is_empty()))
}

fn manifests_it_had(repo: &Repo<'_>) -> anyhow::Result<Vec<String>> {
    let texts = repo
        .history
        .every_text_of(|file| file_name(file) == MANIFEST || CARGO_CONFIGS.contains(&file))?;
    let (configs, manifests): (Vec<_>, Vec<_>) = texts
        .into_iter()
        .partition(|(file, _)| CARGO_CONFIGS.contains(&file.as_str()));
    let mut packages = BTreeSet::from([XTASK.to_owned()]);
    let mut named = BTreeSet::new();
    let aliases = configs.iter().filter_map(|(_, text)| alias_in(text));
    for alias in aliases.chain([alias_here(repo)?]) {
        packages.extend(alias.package);
        named.extend(alias.manifest);
    }
    let mut had = Vec::new();
    for (file, text) in manifests {
        let is_xtask = named.contains(&file)
            || package_in(&text).is_some_and(|package| packages.contains(&package));
        if is_xtask && file != MANIFEST && !had.contains(&file) {
            had.push(file);
        }
    }
    Ok(had)
}

fn package_in(manifest: &str) -> Option<String> {
    let read = manifest.parse::<Table>().ok()?;
    let name = read.get("package")?.get("name")?;
    name.as_str().map(str::to_owned)
}

fn alias_here(repo: &Repo<'_>) -> anyhow::Result<Alias> {
    for config in CARGO_CONFIGS {
        if repo.history.is_a_file(config)
            && let Some(alias) = alias_in(&repo.text(config)?)
        {
            return Ok(alias);
        }
    }
    Ok(Alias::default())
}

fn alias_in(config: &str) -> Option<Alias> {
    let read = config.parse::<Table>().ok()?;
    let words: Vec<&str> = match read.get("alias")?.get(XTASK)? {
        Value::String(alias) => alias.split_whitespace().collect(),
        Value::Array(alias) => alias.iter().filter_map(Value::as_str).collect(),
        _ => return None,
    };
    let given = |options: &[&str]| {
        words.iter().enumerate().find_map(|(at, word)| {
            let (option, value) = match word.split_once('=') {
                Some((option, value)) => (option, Some(value)),
                None => (*word, words.get(at + 1).copied()),
            };
            value.filter(|_| options.contains(&option))
        })
    };
    Some(Alias {
        package: given(&["-p", "--package"]).map(str::to_owned),
        manifest: given(&["--manifest-path"]).and_then(|path| joined("", path)),
    })
}

fn variant(verb: &str) -> String {
    verb.split(['-', '_'])
        .filter_map(|part| {
            let mut letters = part.chars();
            let first = letters.next()?.to_ascii_uppercase();
            Some(format!("{first}{}", letters.as_str()))
        })
        .collect()
}

fn names_the_verb(source: &str, verb: &str) -> bool {
    let variant = variant(verb);
    source.contains(&format!("{verb:?}"))
        || source
            .split(|it: char| !(it.is_ascii_alphanumeric() || it == '_'))
            .any(|word| word == variant)
}

fn pattern(verb: &str) -> String {
    let verb_itself = verb.replace('.', "[.]");
    let variant = variant(&verb_itself);
    format!("\"{verb_itself}\"|(^|[^A-Za-z0-9_]){variant}([^A-Za-z0-9_]|$)")
}
