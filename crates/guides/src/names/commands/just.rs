use std::collections::BTreeSet;

use super::{Judged, Repo, file_name, is_a_dependencys, is_a_placeholder, nothing_defines};
use crate::names::joined;

const NAMES: [&str; 3] = ["justfile", "Justfile", ".justfile"];
const EXTENSION: &str = ".just";
const KEYWORDS_THAT_NAME_NO_RECIPE: [&str; 3] = ["set", "export", "unexport"];

#[derive(Debug, Default)]
struct Recipes {
    names: BTreeSet<String>,
    brought_in: Vec<Vec<String>>,
}

pub fn judge(args: &[&str], repo: &Repo<'_>) -> anyhow::Result<Option<Judged>> {
    let Some(asked) = args.iter().find(|word| !word.contains('=')) else {
        return Ok(None);
    };
    if asked.starts_with('-') || is_a_placeholder(asked) {
        return Ok(None);
    }
    let recipe = asked.rsplit("::").next().unwrap_or(asked);
    let mut files: Vec<String> = repo
        .named(is_a_justfile)
        .into_iter()
        .map(str::to_owned)
        .collect();
    let what = format!("the recipe {recipe}");
    let mut next = 0;
    let mut one_is_not_here = false;
    while let Some(file) = files.get(next) {
        next += 1;
        let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
        let read = recipes_in(&repo.text(file)?);
        if read.names.contains(recipe) {
            return Ok(None);
        }
        let brought: Vec<Option<String>> = read
            .brought_in
            .iter()
            .map(|places| {
                places
                    .iter()
                    .filter_map(|place| joined(folder, place))
                    .find(|place| repo.history.is_a_file(place))
            })
            .collect();
        for file in brought {
            match file {
                Some(file) if !files.contains(&file) => files.push(file),
                Some(_) => {}
                None => one_is_not_here = true,
            }
        }
    }
    if one_is_not_here {
        return Ok(Some(Judged::Unsure(format!(
            "no justfile here has {what}, and one brings in a file that is not here"
        ))));
    }
    let once = repo.once_defined_in(
        recipe,
        &repo.past.recipes,
        |file| {
            !is_a_dependencys(file)
                && (is_a_justfile(file_name(file)) || files.iter().any(|it| it == file))
        },
        |text| recipes_in(text).names,
    )?;
    let is_missed_here = once.iter().any(|file| repo.has(file));
    if !is_missed_here && let Some(removed) = repo.removed_with(&what, &once)? {
        return Ok(Some(removed));
    }
    if files.is_empty() {
        return Ok(Some(nothing_defines(&what)));
    }
    let is_stale = is_missed_here || !repo.only_what_it_once_had_is_stale;
    Ok(Some(if is_stale {
        Judged::Stale(format!(
            "no justfile here has {what}: name one that is there, or restore it"
        ))
    } else {
        Judged::Unsure(format!(
            "no justfile here has {what}, and {}: it may be about another repository",
            repo.nothing_removed_it()
        ))
    }))
}

fn is_a_justfile(name: &str) -> bool {
    NAMES.iter().any(|it| name.eq_ignore_ascii_case(it)) || name.ends_with(EXTENSION)
}

fn recipes_in(text: &str) -> Recipes {
    let mut found = Recipes::default();
    for line in text.lines() {
        let line = match line.strip_prefix('[') {
            Some(attribute) => attribute
                .split_once(']')
                .map_or("", |(_, line)| line.trim_start()),
            None => line,
        };
        let line = line.strip_prefix('@').unwrap_or(line);
        let end = line
            .find(|it: char| !(it.is_ascii_alphanumeric() || "-_".contains(it)))
            .unwrap_or(line.len());
        let (name, rest) = line.split_at(end);
        let after = rest.trim_start();
        if name.is_empty() || after.starts_with(":=") {
            continue;
        }
        let is_a_keyword = !after.starts_with(':');
        match name {
            "alias" if is_a_keyword => found.names.extend(first_word(after)),
            "import" if is_a_keyword => found.brought_in.extend(quoted(after).map(|it| vec![it])),
            "mod" if is_a_keyword => {
                let after = after.trim_start_matches('?').trim_start();
                let module = first_word(after);
                let at = quoted(after).or_else(|| module.clone());
                found.brought_in.extend(at.map(|at| {
                    let below = ["mod.just", "justfile", "Justfile", ".justfile"];
                    let below = below.iter().map(|name| format!("{at}/{name}"));
                    [at.clone(), format!("{at}{EXTENSION}")]
                        .into_iter()
                        .chain(below)
                        .collect()
                }));
                found.names.extend(module);
            }
            _ if is_a_keyword && KEYWORDS_THAT_NAME_NO_RECIPE.contains(&name) => {}
            _ if after.contains(':') => {
                found.names.insert(name.to_owned());
            }
            _ => {}
        }
    }
    found
}

fn first_word(text: &str) -> Option<String> {
    text.split_whitespace().next().map(str::to_owned)
}

fn quoted(text: &str) -> Option<String> {
    let start = text.find(['\'', '"'])?;
    let quote = text[start..].chars().next()?;
    let inside = text[start + 1..].split(quote).next()?;
    Some(inside.to_owned())
}

#[cfg(test)]
mod tests {
    use super::recipes_in;

    #[test]
    fn recipes_aliases_and_modules_are_names_and_settings_and_bodies_are_not() {
        let text = "set shell := [\"sh\", \"-c\"]\nexport A := \"b:c\"\nversion := \"1:2\"\n\n# note: no\nbuild target=\"a:b\" *rest: test\n    echo: no\n@quiet:\n[private] hidden:\nalias b := build\nmod web\nmod? api 'services/api'\nimport? 'local.just'\nset:\n";
        let found = recipes_in(text);
        let names: Vec<&str> = found.names.iter().map(String::as_str).collect();
        assert_eq!(
            names,
            ["api", "b", "build", "hidden", "quiet", "set", "web"]
        );
        let first: Vec<&str> = found.brought_in.iter().map(|it| it[0].as_str()).collect();
        assert_eq!(first, ["web", "services/api", "local.just"]);
    }
}
