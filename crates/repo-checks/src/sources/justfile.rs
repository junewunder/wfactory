use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use super::{Contents, Declared, Place, Runner, expanded, without_its_marks};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct OtherRecipes {
    imports: bool,
    modules: BTreeSet<String>,
}

impl OtherRecipes {
    pub fn might_supply(&self, name: &str) -> bool {
        let module = name.split_once("::").map_or(name, |(module, _)| module);
        self.imports || self.modules.contains(module)
    }
}

const QUOTES: &[&str] = &["'''", "\"\"\"", "```", "'", "\"", "`"];

struct Scanned {
    outside: Vec<(usize, char)>,
    is_open: bool,
}

fn scan(text: &str) -> Scanned {
    let mut outside = Vec::new();
    let mut depth = 0usize;
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        if let Some(quote) = QUOTES.iter().find(|quote| text[at..].starts_with(**quote)) {
            let inside = at + quote.len();
            match closing(&text[inside..], quote) {
                Some(end) => at = inside + end + quote.len(),
                None => {
                    return Scanned {
                        outside,
                        is_open: true,
                    };
                }
            }
            continue;
        }
        match c {
            '#' if depth == 0 => {
                outside.push((at, c));
                break;
            }
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            c if depth == 0 => outside.push((at, c)),
            _ => {}
        }
        at += c.len_utf8();
    }
    Scanned {
        outside,
        is_open: depth > 0,
    }
}

fn closing(text: &str, quote: &str) -> Option<usize> {
    let mut from = 0;
    loop {
        let end = from + text[from..].find(quote)?;
        let slashes = text[..end].len() - text[..end].trim_end_matches('\\').len();
        if !quote.starts_with('"') || slashes.is_multiple_of(2) {
            return Some(end);
        }
        from = end + 1;
    }
}

fn pieces(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut from = 0;
    for (at, c) in scan(text).outside {
        if c.is_whitespace() || c == '#' {
            pieces.push(&text[from..at]);
            from = at + c.len_utf8();
        }
        if c == '#' {
            from = text.len();
        }
    }
    pieces.push(&text[from..]);
    pieces.retain(|piece| !piece.is_empty());
    pieces
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

fn plain_string(text: &str) -> Option<&str> {
    let text = text.trim();
    let quote = QUOTES
        .iter()
        .find(|quote| !quote.starts_with('`') && text.starts_with(**quote))?;
    let inside = &text[quote.len()..];
    let end = closing(inside, quote)?;
    (inside.len() == end + quote.len()).then(|| &inside[..end])
}

fn next_interpolation(text: &str) -> Option<(Range<usize>, &str)> {
    let start = text.find("{{")?;
    let end = start + 2 + text[start + 2..].find("}}")?;
    Some((start..end + 2, text[start + 2..end].trim()))
}

fn recipe(line: &str) -> Option<Declared> {
    let scanned = scan(line);
    let colon = scanned.outside.iter().find(|(_, c)| *c == ':')?.0;
    let mut head = pieces(line[..colon].trim_start_matches('@')).into_iter();
    let name = head.next().filter(|name| is_name(name))?;
    let mut parameters: Vec<(&str, bool)> = Vec::new();
    while let Some(parameter) = head.next() {
        if parameter == "=" {
            head.next()?;
            parameters.last_mut()?.1 = true;
            continue;
        }
        let bare = parameter.split('=').next()?;
        let may_be_left_out = parameter.contains('=') || bare.starts_with('*');
        let bare = bare.trim_start_matches(['+', '*', '$']);
        if !is_name(bare) {
            return None;
        }
        parameters.push((bare, may_be_left_out));
    }
    let needs: Vec<String> = parameters
        .iter()
        .filter(|(_, may_be_left_out)| !may_be_left_out)
        .map(|(name, _)| (*name).to_owned())
        .collect();
    let placeholders: String = needs.iter().map(|name| format!(" <{name}>")).collect();
    let calls = pieces(&line[colon + 1..])
        .into_iter()
        .filter(|piece| *piece != "&&")
        .filter_map(|piece| {
            piece
                .trim_start_matches('(')
                .split([' ', ')'])
                .find(|word| !word.is_empty())
        })
        .map(str::to_owned)
        .collect();
    Some(Declared {
        name: name.to_owned(),
        command: format!("just {name}{placeholders}"),
        needs,
        takes_arguments: !parameters.is_empty(),
        calls,
        ..Declared::default()
    })
}

fn says_default(attribute: &str) -> bool {
    attribute
        .trim_matches(['[', ']'])
        .split(',')
        .any(|name| name.trim() == "default")
}

fn body(lines: &[String], variables: &BTreeMap<String, String>) -> Vec<String> {
    let lines = lines.iter().map(|line| {
        let value_of = |name: &str| variables.get(name).map(String::as_str);
        expanded(line.trim(), value_of, next_interpolation)
    });
    if lines
        .clone()
        .find(|line| !line.is_empty())
        .is_some_and(|line| line.starts_with("#!"))
    {
        return vec![lines.collect::<Vec<_>>().join("\n")];
    }
    let mut joined: Vec<String> = Vec::new();
    let mut goes_on = false;
    for line in lines {
        let kept = line.strip_suffix('\\').unwrap_or(&line);
        match joined.last_mut() {
            Some(before) if goes_on => {
                before.push(' ');
                before.push_str(kept);
            }
            _ => joined.push(kept.to_owned()),
        }
        goes_on = kept.len() < line.len();
    }
    joined
        .iter()
        .map(|line| without_its_marks(line, &['@', '-']))
        .collect()
}

pub fn read(place: &Place<'_>, text: &str) -> Result<Contents, String> {
    let mut contents = Contents::default();
    let mut variables = BTreeMap::new();
    let mut aliases: Vec<(String, String)> = Vec::new();
    let mut bodies: Vec<(Declared, Vec<String>)> = Vec::new();
    let mut in_a_recipe = false;
    let mut next_is_the_default = false;
    let mut lines = text.lines().enumerate();
    while let Some((at, line)) = lines.next() {
        let number = at + 1;
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with([' ', '\t']) {
            match bodies.last_mut() {
                Some((_, body)) if in_a_recipe => body.push(line.to_owned()),
                _ => return Err(format!("line {number}: it is indented under no recipe")),
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        let mut whole = line.to_owned();
        loop {
            if let Some(kept) = whole.strip_suffix('\\') {
                whole.truncate(kept.len());
            } else if scan(&whole).is_open {
                whole.push('\n');
            } else {
                break;
            }
            match lines.next() {
                Some((_, next)) => whole.push_str(next),
                None => {
                    return Err(format!(
                        "line {number}: a quote or bracket opened here is never closed"
                    ));
                }
            }
        }
        in_a_recipe = false;
        let words = pieces(&whole);
        match words.as_slice() {
            [attribute] if attribute.starts_with('[') => {
                next_is_the_default |= says_default(attribute);
            }
            ["set", ..] if !whole.starts_with("set:") => {}
            ["unexport", _] => {}
            ["alias", alias, ":=", recipe] => {
                aliases.push(((*alias).to_owned(), (*recipe).to_owned()));
            }
            ["import" | "import?", path] => {
                contents.other_recipes.imports = true;
                let path = plain_string(path).unwrap_or(path);
                if place.has(path) {
                    contents.left_out.push(format!(
                        "line {number}: it imports {path}, whose recipes are not listed"
                    ));
                }
            }
            ["mod" | "mod?", name, path @ ..] if path.len() <= 1 => {
                contents.other_recipes.modules.insert((*name).to_owned());
                let path = path.first().and_then(|path| plain_string(path));
                let folder = path.unwrap_or(name);
                let file = path.map_or_else(|| format!("{name}.just"), str::to_owned);
                if place.has(&file)
                    || std::iter::once("mod.just")
                        .chain(Runner::Just.file_names().iter().copied())
                        .any(|file| place.has(&format!("{folder}/{file}")))
                {
                    contents.left_out.push(format!(
                        "line {number}: it has the module {name}, whose recipes are not listed"
                    ));
                }
            }
            _ => {
                if let Some((name, value)) = assignment(&whole) {
                    if let Some(value) = plain_string(value) {
                        variables.insert(name.to_owned(), value.to_owned());
                    }
                } else if let Some(mut recipe) = recipe(&whole) {
                    recipe.is_the_default = std::mem::take(&mut next_is_the_default);
                    bodies.push((recipe, Vec::new()));
                    in_a_recipe = true;
                } else {
                    return Err(format!(
                        "line {number}: neither a recipe, a setting nor an assignment"
                    ));
                }
            }
        }
    }
    if !bodies.iter().any(|(recipe, _)| recipe.is_the_default)
        && let Some((first, _)) = bodies.first_mut()
    {
        first.is_the_default = true;
    }
    for (mut recipe, lines) in bodies {
        recipe.runs = body(&lines, &variables);
        recipe.aliases = aliases
            .iter()
            .filter(|(_, of)| *of == recipe.name)
            .map(|(alias, _)| alias.clone())
            .collect();
        match contents
            .declared
            .iter_mut()
            .find(|known| known.name == recipe.name)
        {
            Some(known) => {
                known.may_skip_runs = (0..known.runs.len()).collect();
                known.may_skip_calls = known.calls.iter().cloned().collect();
                known.adds(recipe.runs, recipe.calls, true);
            }
            None => contents.declared.push(recipe),
        }
    }
    Ok(contents)
}

fn assignment(line: &str) -> Option<(&str, &str)> {
    let scanned = scan(line);
    let at = scanned.outside.iter().find(|(_, c)| *c == ':')?.0;
    let value = line[at..].strip_prefix(":=")?;
    let name = line[..at].trim();
    let name = name.strip_prefix("export ").unwrap_or(name).trim();
    let value = scan(value)
        .outside
        .iter()
        .find(|(_, c)| *c == '#')
        .map_or(value, |(comment, _)| &value[..*comment]);
    is_name(name).then_some((name, value))
}
