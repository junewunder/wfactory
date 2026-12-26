use toml::{Table, Value};

use super::{Judged, Repo, is_a_placeholder};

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
    let Some(folder) = folder_of_xtask(repo)? else {
        let manifest = format!("{XTASK}/{MANIFEST}");
        return repo.nothing_defines(&what, &[&manifest]).map(Some);
    };
    let sources = repo
        .files
        .iter()
        .filter_map(|file| file.to_str())
        .filter(|file| file.starts_with(&folder) && file.ends_with(".rs"));
    for source in sources {
        if names_the_verb(&repo.text(source)?, verb) {
            return Ok(None);
        }
    }
    let once = repo
        .history
        .commits_that_changed_how_often(&pattern(verb), true, &folder)?;
    Ok(Some(if once.is_empty() {
        Judged::Unsure(format!("the sources in {folder} do not name {what}"))
    } else {
        Judged::Stale(format!(
            "the sources in {folder} no longer name {what}: name one that is there, or restore it"
        ))
    }))
}

fn folder_of_xtask(repo: &Repo<'_>) -> anyhow::Result<Option<String>> {
    let package = package_the_alias_runs(repo)?.unwrap_or_else(|| XTASK.to_owned());
    for manifest in repo.named(|name| name == MANIFEST) {
        let read = repo.text(manifest)?.parse::<Table>().unwrap_or_default();
        let name = read.get("package").and_then(|it| it.get("name"));
        if name.and_then(Value::as_str) == Some(&package) {
            let folder = manifest.strip_suffix(MANIFEST).unwrap_or_default();
            return Ok((!folder.is_empty()).then(|| folder.to_owned()));
        }
    }
    Ok(None)
}

fn package_the_alias_runs(repo: &Repo<'_>) -> anyhow::Result<Option<String>> {
    for config in CARGO_CONFIGS {
        if !repo.history.is_a_file(config) {
            continue;
        }
        let read = repo.text(config)?.parse::<Table>().unwrap_or_default();
        let words: Vec<String> = match read.get("alias").and_then(|it| it.get(XTASK)) {
            Some(Value::String(alias)) => alias.split_whitespace().map(str::to_owned).collect(),
            Some(Value::Array(alias)) => alias
                .iter()
                .filter_map(|word| word.as_str().map(str::to_owned))
                .collect(),
            _ => continue,
        };
        let named = words
            .iter()
            .skip_while(|word| !matches!(word.as_str(), "-p" | "--package"))
            .nth(1);
        let joined = words
            .iter()
            .find_map(|word| word.strip_prefix("--package="));
        return Ok(named.cloned().or_else(|| joined.map(str::to_owned)));
    }
    Ok(None)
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
