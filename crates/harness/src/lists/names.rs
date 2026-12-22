use std::collections::{BTreeMap, BTreeSet};

const UNFORMATTED_GAP: &str = "  ";

type Path = Vec<String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Use,
    Mod,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Heading {
    kind: Kind,
    visibility: String,
    attributes: Vec<String>,
}

#[derive(Debug, Clone)]
struct Item {
    heading: Heading,
    paths: Vec<Path>,
}

pub struct Rendered {
    pub text: String,
    pub unformatted: Vec<String>,
}

pub fn merged([base, ancestor, pr]: [&str; 3]) -> Option<Rendered> {
    let [base, ancestor, pr] = [items(base)?, items(ancestor)?, items(pr)?];
    let [in_base, in_ancestor, in_pr] = [&base, &ancestor, &pr].map(|side| names(side));
    let holds = |name: &(Heading, Path)| match (in_base.contains(name), in_pr.contains(name)) {
        (true, true) => true,
        (false, false) => false,
        _ => !in_ancestor.contains(name),
    };
    let mut joined = base.clone();
    for item in &mut joined {
        let heading = &item.heading;
        item.paths
            .retain(|path| holds(&(heading.clone(), path.clone())));
    }
    for item in &pr {
        let new: Vec<Path> = item
            .paths
            .iter()
            .filter(|path| {
                let name = (item.heading.clone(), (*path).clone());
                !in_base.contains(&name) && holds(&name)
            })
            .cloned()
            .collect();
        if new.is_empty() {
            continue;
        }
        match base.iter().position(|host| host.takes_names_of(item)) {
            Some(host) => joined[host].paths.extend(new),
            None => joined.push(Item {
                heading: item.heading.clone(),
                paths: new,
            }),
        }
    }
    joined.retain(|item| !item.paths.is_empty());
    let [bound, bound_in_base, bound_in_pr] = [&joined, &base, &pr].map(|side| bound(side));
    if bound.iter().any(|name| {
        let times = |names: &[&str]| names.iter().filter(|other| *other == name).count();
        times(&bound) > times(&bound_in_base).max(times(&bound_in_pr))
    }) {
        return None;
    }
    let mut rendered = Rendered {
        text: String::new(),
        unformatted: Vec::new(),
    };
    for item in &joined {
        for attribute in &item.heading.attributes {
            rendered.text.push_str(attribute);
            rendered.text.push('\n');
        }
        let line = item.declaration();
        rendered.text.push_str(&line);
        rendered.text.push('\n');
        rendered.unformatted.push(line);
    }
    Some(rendered)
}

pub fn start_of_open_item(text: &str) -> Option<usize> {
    let after_last_item = text.rfind(';').map_or(0, |end| end + 1);
    let mut start = text.len();
    let mut at = after_last_item;
    for line in text[after_last_item..].split_inclusive('\n') {
        if after_visibility(line).starts_with("use ") {
            start = at;
        }
        at += line.len();
    }
    while let Some(line) = text[..start].split_inclusive('\n').next_back() {
        if line.trim_start().starts_with("#[") {
            start -= line.len();
        } else if line.trim_end().ends_with(']') {
            return None;
        } else {
            break;
        }
    }
    Some(start)
}

fn after_visibility(line: &str) -> &str {
    let line = line.trim_start();
    let line = line.strip_prefix("pub").unwrap_or(line);
    match line.strip_prefix('(').and_then(|rest| rest.split_once(')')) {
        Some((_, rest)) => rest,
        None => line,
    }
    .trim_start()
}

pub fn hold_in_whole_file(merged: &str, [base, ancestor, pr]: [&str; 3]) -> bool {
    let [Some(merged), Some(base), Some(ancestor), Some(pr)] =
        [merged, base, ancestor, pr].map(times_in_file)
    else {
        return false;
    };
    let names: BTreeSet<_> = [&merged, &base, &ancestor, &pr]
        .into_iter()
        .flat_map(BTreeMap::keys)
        .collect();
    names.into_iter().all(|name| {
        let [merged, base, ancestor, pr] =
            [&merged, &base, &ancestor, &pr].map(|side| side.get(name).copied().unwrap_or(0));
        merged == if base == ancestor { pr } else { base }
            && (base == ancestor || pr == ancestor || base == pr)
    })
}

fn times_in_file(text: &str) -> Option<BTreeMap<(Heading, Path), usize>> {
    let mut times = BTreeMap::new();
    let mut attributes = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let start = attributes.take().unwrap_or(at);
        let declares = after_visibility(line);
        if line.trim_start().starts_with("#[") {
            attributes = Some(start);
        } else if declares.starts_with("use ")
            || declares.starts_with("mod ") && line.trim_end().ends_with(';')
        {
            let end = at + text[at..].find(';')?;
            for item in items(&text[start..=end])? {
                for path in item.paths {
                    *times.entry((item.heading.clone(), path)).or_default() += 1;
                }
            }
        }
        at += line.len();
    }
    Some(times)
}

impl Item {
    fn takes_names_of(&self, other: &Item) -> bool {
        self.heading == other.heading
            && self.heading.kind == Kind::Use
            && (self.paths.iter().any(|path| other.paths.contains(path))
                || (self.paths.len() > 1 || other.paths.len() > 1)
                    && self.module() == other.module())
    }

    fn module(&self) -> &[String] {
        let Some((first, others)) = self.paths.split_first() else {
            return &[];
        };
        let shared = others.iter().fold(first.len() - 1, |shared, path| {
            first[..shared]
                .iter()
                .zip(path)
                .take_while(|(one, other)| one == other)
                .count()
        });
        &first[..shared]
    }

    fn declaration(&self) -> String {
        let keyword = match self.heading.kind {
            Kind::Use => "use",
            Kind::Mod => "mod",
        };
        let paths: Vec<&[String]> = self.paths.iter().map(Vec::as_slice).collect();
        format!(
            "{} {keyword}{UNFORMATTED_GAP}{};",
            self.heading.visibility,
            tree(&paths)
        )
        .trim_start()
        .to_owned()
    }
}

fn names(items: &[Item]) -> BTreeSet<(Heading, Path)> {
    items
        .iter()
        .flat_map(|item| {
            item.paths
                .iter()
                .map(|path| (item.heading.clone(), path.clone()))
        })
        .collect()
}

fn bound(items: &[Item]) -> Vec<&str> {
    items
        .iter()
        .flat_map(|item| &item.paths)
        .filter_map(|path| {
            let (last, module) = path.split_last()?;
            match last.split_once(" as ") {
                Some((_, alias)) => Some(alias),
                None if last == "self" => module.last().map(String::as_str),
                None => Some(last.as_str()),
            }
        })
        .filter(|name| !["*", "_"].contains(name))
        .collect()
}

fn tree(paths: &[&[String]]) -> String {
    let mut branches: Vec<(&str, Vec<&[String]>)> = Vec::new();
    for path in paths {
        let Some((first, rest)) = path.split_first() else {
            continue;
        };
        match branches
            .iter_mut()
            .find(|(name, below)| name == first && !below.is_empty() && !rest.is_empty())
        {
            Some((_, below)) => below.push(rest),
            None => branches.push((first, Vec::from_iter((!rest.is_empty()).then_some(rest)))),
        }
    }
    let written: Vec<String> = branches
        .iter()
        .map(|(name, below)| match below[..] {
            [] => (*name).to_owned(),
            [[own]] if own.split(' ').next() == Some("self") => format!("{name}::{{{own}}}"),
            _ => format!("{name}::{}", tree(below)),
        })
        .collect();
    match &written[..] {
        [only] => only.clone(),
        _ => format!("{{{}}}", written.join(", ")),
    }
}

fn items(text: &str) -> Option<Vec<Item>> {
    if text.lines().any(|line| line.trim().is_empty()) {
        return None;
    }
    let mut tokens = Tokens(tokens(text)?.into_iter().peekable());
    let mut items = Vec::new();
    while tokens.0.peek().is_some() {
        items.push(tokens.item()?);
    }
    Some(items)
}

fn tokens(text: &str) -> Option<Vec<&str>> {
    let mut tokens = Vec::new();
    let mut rest = text.trim_start();
    while let Some(first) = rest.chars().next() {
        let length = match first {
            '#' => attribute_length(rest)?,
            ':' if rest.starts_with("::") => 2,
            '{' | '}' | '(' | ')' | ',' | ';' | '*' => 1,
            _ => rest.find(|next| !is_in_word(next)).unwrap_or(rest.len()),
        };
        if length == 0 {
            return None;
        }
        let (token, after) = rest.split_at(length);
        tokens.push(token);
        rest = after.trim_start();
    }
    Some(tokens)
}

fn is_in_word(next: char) -> bool {
    next.is_alphanumeric() || next == '_'
}

fn attribute_length(text: &str) -> Option<usize> {
    if !text.starts_with("#[") || text.starts_with("#[macro_use]") {
        return None;
    }
    let mut depth = 0;
    for (at, next) in text.char_indices() {
        match next {
            '[' => depth += 1,
            ']' if depth == 1 => return Some(at + 1),
            ']' => depth -= 1,
            _ => {}
        }
    }
    None
}

struct Tokens<'a>(std::iter::Peekable<std::vec::IntoIter<&'a str>>);

impl Tokens<'_> {
    fn eats(&mut self, token: &str) -> bool {
        self.0.next_if_eq(&token).is_some()
    }

    fn word(&mut self) -> Option<String> {
        let word = self.0.next()?;
        word.chars().all(is_in_word).then(|| word.to_owned())
    }

    fn item(&mut self) -> Option<Item> {
        let mut attributes = Vec::new();
        while let Some(attribute) = self.0.next_if(|token| token.starts_with('#')) {
            attributes.push(attribute.to_owned());
        }
        let mut visibility = String::new();
        if self.eats("pub") {
            visibility.push_str("pub");
            if self.eats("(") {
                let mut within = Vec::new();
                while !self.eats(")") {
                    within.push(self.word()?);
                }
                visibility.push_str(&format!("({})", within.join(" ")));
            }
        }
        let mut paths = Vec::new();
        let kind = match self.0.next()? {
            "use" => {
                let root = Vec::from_iter(self.eats("::").then(String::new));
                self.paths_below(root, &mut paths)?;
                Kind::Use
            }
            "mod" => {
                paths.push(vec![self.word()?]);
                Kind::Mod
            }
            _ => return None,
        };
        (self.eats(";") && !paths.is_empty()).then_some(Item {
            heading: Heading {
                kind,
                visibility,
                attributes,
            },
            paths,
        })
    }

    fn paths_below(&mut self, mut path: Path, found: &mut Vec<Path>) -> Option<()> {
        loop {
            if self.eats("{") {
                while !self.eats("}") {
                    self.paths_below(path.clone(), found)?;
                    if !self.eats(",") && self.0.peek() != Some(&"}") {
                        return None;
                    }
                }
                return Some(());
            }
            let mut last = match self.eats("*") {
                true => String::from("*"),
                false => self.word()?,
            };
            if self.eats("::") {
                path.push(last);
                continue;
            }
            if self.eats("as") {
                last = format!("{last} as {}", self.word()?);
            }
            path.push(last);
            found.push(path);
            return Some(());
        }
    }
}
