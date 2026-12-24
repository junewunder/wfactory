use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use super::entries::{Named, changed_by_one_side, in_order};
use super::names::{self, Rendered};
use super::syntax::{Part, Tree, trees};
use super::{Piece, conflicts, prose};

const QUALIFIERS: [&str; 5] = ["pub", "async", "unsafe", "default", "extern"];
const ENDS_AT_A_SEMICOLON: [&str; 4] = ["const", "static", "type", "use"];
const HOLD_DECLARATIONS: [&str; 3] = ["impl", "mod", "trait"];
const HOLD_FIELDS: [&str; 2] = ["struct", "union"];
const SHOWN_TO_A_READER: [&str; 4] = ["about", "after_help", "help", "long_about"];

pub fn merged(tree: &Path, sides: [&str; 3], of_lines: bool) -> io::Result<Option<Rendered>> {
    let [Some(base), Some(ancestor), Some(pr)] = sides.map(trees) else {
        return Ok(None);
    };
    let [base, ancestor, pr] = [
        (sides[0], base.as_slice()),
        (sides[1], ancestor.as_slice()),
        (sides[2], pr.as_slice()),
    ]
    .map(|(source, trees)| Part { source, trees });
    let mut merge = Merge {
        tree,
        of_lines,
        unformatted: Vec::new(),
    };
    let text = merge.list([base, ancestor, pr], Holds::Declarations)?;
    Ok(text.map(|text| Rendered {
        text,
        unformatted: merge.unformatted,
    }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holds {
    Declarations,
    Variants,
    Fields,
    Arms,
    Values,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Of {
    Names,
    Code,
    Lists(Holds),
}

#[derive(Debug, Clone)]
struct Element<'a> {
    name: String,
    of: Of,
    part: Part<'a>,
    apart: Option<bool>,
    order_matters: bool,
}

struct Placed {
    name: String,
    text: String,
    apart: Option<bool>,
}

impl Named for Element<'_> {
    type Name = str;

    fn name(&self) -> &str {
        &self.name
    }
}

impl Named for Placed {
    type Name = str;

    fn name(&self) -> &str {
        &self.name
    }
}

struct Merge<'a> {
    tree: &'a Path,
    of_lines: bool,
    unformatted: Vec<String>,
}

impl Merge<'_> {
    fn list(&mut self, sides: [Part<'_>; 3], holds: Holds) -> io::Result<Option<String>> {
        let [Some(base), Some(ancestor), Some(pr)] = sides.map(|side| elements(side, holds)) else {
            return Ok(None);
        };
        let sides = [base.as_slice(), ancestor.as_slice(), pr.as_slice()];
        if both_replaced_one(sides) {
            return Ok(None);
        }
        let names: BTreeSet<&str> = sides.into_iter().flatten().map(Element::name).collect();
        let mut kept = Vec::new();
        for name in names {
            let versions = sides.map(|side| side.iter().find(|element| element.name == name));
            let tokens = versions.map(|version| version.map(|element| element.part.tokens()));
            let is_new = versions[1].is_none();
            let text = match changed_by_one_side([0, 1, 2].map(|side| tokens[side].as_ref())) {
                Some(None) => continue,
                Some(Some(chosen)) => versions
                    .into_iter()
                    .flatten()
                    .find(|version| version.part.tokens() == *chosen)
                    .map(|version| version.part.text().to_owned()),
                None => match versions {
                    [Some(base), Some(ancestor), Some(pr)] => self.element([base, ancestor, pr])?,
                    _ => None,
                },
            };
            let Some(text) = text else {
                return Ok(None);
            };
            let any = versions.into_iter().flatten().next();
            if is_new && any.is_some_and(|element| element.order_matters) {
                return Ok(None);
            }
            kept.push(Placed {
                name: name.to_owned(),
                text,
                apart: versions
                    .into_iter()
                    .flatten()
                    .find_map(|element| element.apart),
            });
        }
        Ok(in_order(sides, kept).map(|kept| written(&kept, holds)))
    }

    fn element(&mut self, versions: [&Element<'_>; 3]) -> io::Result<Option<String>> {
        let parts = versions.map(|version| version.part);
        if versions[1].of == Of::Names {
            return Ok(names::merged(parts.map(|part| part.text())).map(|names| {
                self.unformatted.extend(names.unformatted);
                names.text
            }));
        }
        if let Some(clean) = self.by_lines(parts)? {
            return Ok(Some(clean));
        }
        match versions[1].of {
            Of::Lists(holds) => self.of_one_shape(parts, Some(holds)),
            Of::Code | Of::Names => self.of_one_shape(parts, None),
        }
    }

    fn by_lines(&self, sides: [Part<'_>; 3]) -> io::Result<Option<String>> {
        let texts = sides.map(|side| format!("{}\n", side.text()));
        let pieces = conflicts(self.tree, texts.each_ref().map(String::as_str))?;
        Ok(match pieces.as_deref() {
            Some([Piece::Agreed(text)]) => Some(text.trim_end().to_owned()),
            _ => None,
        })
    }

    fn of_one_shape(
        &mut self,
        sides: [Part<'_>; 3],
        holds: Option<Holds>,
    ) -> io::Result<Option<String>> {
        let [base, ancestor, pr] = sides;
        let same = |one: &Tree, other: &Tree| {
            matches!(
                (one, other),
                (Tree::Text(_), Tree::Text(_)) | (Tree::Group { .. }, Tree::Group { .. })
            )
        };
        let count = base.trees.len();
        if count != ancestor.trees.len() || count != pr.trees.len() {
            return Ok(None);
        }
        let last_group = base
            .trees
            .iter()
            .rposition(|tree| matches!(tree, Tree::Group { .. }));
        let mut text = String::new();
        let mut written_to = base.trees.first().map_or(0, |tree| tree.at().start);
        let mut groups_changed = 0;
        for at in 0..count {
            let one = sides.map(|side| side.only(at..at + 1));
            let tokens = one.map(|part| part.tokens());
            if tokens[0] == tokens[1] && tokens[1] == tokens[2] {
                continue;
            }
            let [in_base, in_ancestor, in_pr] = one.map(|part| &part.trees[0]);
            if !same(in_base, in_ancestor) || !same(in_ancestor, in_pr) {
                return Ok(None);
            }
            groups_changed += usize::from(matches!(in_base, Tree::Group { .. }));
            let chosen = match changed_by_one_side([0, 1, 2].map(|side| Some(&tokens[side]))) {
                Some(Some(chosen)) => one
                    .iter()
                    .find(|part| part.tokens() == *chosen)
                    .map(|part| part.text().to_owned()),
                _ if matches!(in_base, Tree::Text(_)) => {
                    let named = at.checked_sub(2).and_then(|name| base.word(name));
                    if !named.is_some_and(|name| SHOWN_TO_A_READER.contains(&name))
                        || !base.is(at - 1, "=")
                    {
                        return Ok(None);
                    }
                    prose::merged_literal(self.tree, one.map(|part| part.text()))?
                }
                _ => {
                    let holds = holds.filter(|_| Some(at) == last_group);
                    self.group(one, holds)?
                }
            };
            let Some(chosen) = chosen else {
                return Ok(None);
            };
            let place = in_base.at();
            text.push_str(&base.source[written_to..place.start]);
            text.push_str(&chosen);
            written_to = place.end;
        }
        if groups_changed > 1 && holds.is_none() {
            return Ok(None);
        }
        if let Some(last) = base.trees.last() {
            text.push_str(&base.source[written_to..last.at().end]);
        }
        Ok(Some(text))
    }

    fn group(&mut self, sides: [Part<'_>; 3], holds: Option<Holds>) -> io::Result<Option<String>> {
        let delimiter = sides[1].text().chars().next().unwrap_or_default();
        if !sides.iter().all(|side| side.text().starts_with(delimiter)) {
            return Ok(None);
        }
        let within = sides.map(|side| match &side.trees[0] {
            Tree::Group { within, .. } => Part {
                source: side.source,
                trees: within,
            },
            _ => side,
        });
        let holds = holds.or_else(|| match delimiter {
            '{' if within.iter().all(|side| holds_arms(*side)) => Some(Holds::Arms),
            '{' if within.iter().all(|side| holds_fields(*side)) => Some(Holds::Fields),
            '[' if self.of_lines => Some(Holds::Values),
            _ => None,
        });
        let merged = match holds {
            Some(holds) => self.list(within, holds)?,
            None => match self.of_one_shape(within, None)? {
                Some(merged) => Some(merged),
                None if self.of_lines && delimiter == '{' => self.lines_both_added(within)?,
                None => None,
            },
        };
        let text = sides[0].text();
        Ok(merged.map(|merged| {
            format!(
                "{}\n{}\n{}",
                &text[..1],
                merged.trim_end(),
                &text[text.len() - 1..]
            )
        }))
    }

    fn lines_both_added(&self, sides: [Part<'_>; 3]) -> io::Result<Option<String>> {
        let texts = sides.map(|side| format!("{}\n", side.text()));
        let Some(pieces) = conflicts(self.tree, texts.each_ref().map(String::as_str))? else {
            return Ok(None);
        };
        let mut joined = String::new();
        for piece in pieces {
            match piece {
                Piece::Agreed(text) => joined.push_str(&text),
                Piece::Conflict { base, ancestor, pr }
                    if ancestor.is_empty() && trees(&base).is_some() && trees(&pr).is_some() =>
                {
                    joined.push_str(&base);
                    joined.push_str(&pr);
                }
                Piece::Conflict { .. } => return Ok(None),
            }
        }
        Ok(Some(joined))
    }
}

fn both_replaced_one([base, ancestor, pr]: [&[Element<'_>]; 3]) -> bool {
    let holds = |side: &[Element<'_>], name: &str| side.iter().any(|other| other.name == name);
    let adds = |side: &[Element<'_>], other: &[Element<'_>]| {
        side.iter()
            .any(|new| !holds(ancestor, &new.name) && !holds(other, &new.name))
    };
    ancestor
        .iter()
        .any(|old| !holds(base, &old.name) && !holds(pr, &old.name))
        && adds(base, pr)
        && adds(pr, base)
}

fn written(kept: &[Placed], holds: Holds) -> String {
    let mut text = String::new();
    for (at, element) in kept.iter().enumerate() {
        let declares = holds == Holds::Declarations;
        let next_is_apart = || kept.get(at + 1).and_then(|next| next.apart);
        if at > 0 && element.apart.or_else(next_is_apart).unwrap_or(declares) {
            text.push('\n');
        }
        text.push_str(element.text.trim_end());
        text.push_str(match holds {
            Holds::Declarations => "\n",
            Holds::Arms if element.text.trim_end().ends_with('}') => "\n",
            _ => ",\n",
        });
    }
    text
}

fn elements(side: Part<'_>, holds: Holds) -> Option<Vec<Element<'_>>> {
    let ranges = match holds {
        Holds::Declarations => declared(side)?,
        Holds::Arms => arms(side)?,
        Holds::Variants | Holds::Fields | Holds::Values => between_commas(side),
    };
    let mut found: Vec<Element<'_>> = Vec::new();
    for range in ranges {
        let part = side.only(range.clone());
        let apart = range.start.checked_sub(1).map(|before| {
            let gap = side.trees[before].at().end..side.trees[range.start].at().start;
            side.source[gap].matches('\n').count() > 1
        });
        let (name, of) = match holds {
            Holds::Declarations => declaration(part)?,
            Holds::Arms => (arm(part)?, Of::Code),
            Holds::Values => (part.tokens().join(" "), Of::Code),
            Holds::Variants | Holds::Fields => (part.word(name_at(part))?.to_owned(), Of::Code),
        };
        let beside = found
            .last_mut()
            .filter(|last| of == Of::Names && last.of == Of::Names && apart == Some(false));
        if let Some(last) = beside {
            let start = range.start - last.part.trees.len();
            last.part = side.only(start..range.end);
            continue;
        }
        let guarded = holds == Holds::Arms && (0..part.trees.len()).any(|at| part.is(at, "if"));
        found.push(Element {
            name,
            of,
            part,
            apart,
            order_matters: guarded,
        });
    }
    let mut runs = 0;
    for run in found.iter_mut().filter(|element| element.of == Of::Names) {
        runs += 1;
        run.name = format!("use and mod lines {runs}");
    }
    Some(found)
}

fn after_attributes(part: Part<'_>) -> usize {
    let mut at = 0;
    while part.is(at, "#") {
        at += 1 + usize::from(part.is(at + 1, "!"));
        at += usize::from(part.opens(at, '['));
    }
    at
}

fn name_at(part: Part<'_>) -> usize {
    let mut at = after_attributes(part);
    if part.is(at, "pub") {
        at += 1 + usize::from(part.opens(at + 1, '('));
    }
    at
}

fn between_commas(side: Part<'_>) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    for at in 0..=side.trees.len() {
        if at == side.trees.len() || side.is(at, ",") {
            if at > start {
                ranges.push(start..at);
            }
            start = at + 1;
        }
    }
    ranges
}

fn holds_fields(side: Part<'_>) -> bool {
    let fields = between_commas(side);
    !fields.is_empty()
        && (0..side.trees.len()).all(|at| !side.is(at, ";"))
        && fields.into_iter().all(|range| {
            let field = side.only(range);
            let name = name_at(field);
            field.word(name).is_some() && field.is(name + 1, ":") && !field.is(name + 2, ":")
        })
}

fn arrow(side: Part<'_>, from: usize) -> Option<usize> {
    (from..side.trees.len())
        .take_while(|at| !side.is(*at, ";"))
        .find(|at| side.is(*at, "=") && side.is(at + 1, ">"))
}

fn holds_arms(side: Part<'_>) -> bool {
    arms(side).is_some_and(|arms| !arms.is_empty())
}

fn arms(side: Part<'_>) -> Option<Vec<std::ops::Range<usize>>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    while start < side.trees.len() {
        let body = arrow(side, start)? + 2;
        let after_block = body + 1;
        let is_block =
            side.opens(body, '{') && !side.is(after_block, ".") && !side.is(after_block, "?");
        let end = if is_block {
            after_block
        } else {
            (body..side.trees.len())
                .find(|at| side.is(*at, ","))
                .unwrap_or(side.trees.len())
        };
        ranges.push(start..end);
        start = end + usize::from(side.is(end, ","));
    }
    Some(ranges)
}

fn arm(part: Part<'_>) -> Option<String> {
    Some(part.only(0..arrow(part, 0)?).tokens().join(" "))
}

fn declared(side: Part<'_>) -> Option<Vec<std::ops::Range<usize>>> {
    let mut ranges = Vec::new();
    let mut start = 0;
    while start < side.trees.len() {
        let rest = side.only(start..side.trees.len());
        let keyword = keyword_at(rest)?;
        let only_semicolon =
            ENDS_AT_A_SEMICOLON.contains(&rest.word(keyword)?) && !rest.is(keyword + 1, "fn");
        let last = (keyword..rest.trees.len())
            .find(|at| rest.is(*at, ";") || !only_semicolon && rest.opens(*at, '{'))?;
        ranges.push(start..start + last + 1);
        start += last + 1;
    }
    Some(ranges)
}

fn keyword_at(part: Part<'_>) -> Option<usize> {
    let mut at = name_at(part);
    while part.word(at).is_some_and(|word| QUALIFIERS.contains(&word))
        || matches!(part.trees.get(at), Some(Tree::Text(_)))
    {
        at += 1;
    }
    part.word(at).map(|_| at)
}

fn declaration(part: Part<'_>) -> Option<(String, Of)> {
    let keyword = keyword_at(part)?;
    let word = part.word(keyword)?;
    let ends_at_once = part.is(part.trees.len() - 1, ";");
    if word == "use" || word == "mod" && ends_at_once {
        return Some((String::new(), Of::Names));
    }
    let of = if HOLD_DECLARATIONS.contains(&word) {
        Of::Lists(Holds::Declarations)
    } else if word == "enum" {
        Of::Lists(Holds::Variants)
    } else if HOLD_FIELDS.contains(&word) && !ends_at_once {
        Of::Lists(Holds::Fields)
    } else {
        Of::Code
    };
    let name = match word {
        "impl" => without_paths(&part.only(keyword..part.trees.len() - 1).tokens()),
        "const" if part.is(keyword + 1, "fn") => format!("fn {}", part.word(keyword + 2)?),
        "fn" | "mod" | "trait" | "const" | "static" => {
            format!("{word} {}", part.word(keyword + 1)?)
        }
        "struct" | "enum" | "union" | "type" => format!("type {}", part.word(keyword + 1)?),
        _ => part.tokens().join(" "),
    };
    Some((name, of))
}

fn without_paths(tokens: &[&str]) -> String {
    let mut named = Vec::new();
    for token in tokens {
        if *token == ":" && named.last() == Some(&":") {
            named.pop();
            named.pop();
        } else {
            named.push(*token);
        }
    }
    named.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by_name(ancestor: &str, base: &str, pr: &str) -> io::Result<Option<String>> {
        let dir = tempfile::tempdir()?;
        std::process::Command::new("git")
            .current_dir(dir.path())
            .args(["init", "-q"])
            .status()?;
        let merged = merged(dir.path(), [base, ancestor, pr], false)?;
        Ok(merged.map(|merged| spaced(&merged.text)))
    }

    fn spaced(text: &str) -> String {
        trees(text).map_or_else(String::new, |trees| {
            Part {
                source: text,
                trees: &trees,
            }
            .tokens()
            .join(" ")
        })
    }

    const BEFORE: &str = r#"
use a::B;

pub struct Set {
    one: u8,
}

impl Set {
    fn new() -> Set {
        Set { one: 1 }
    }
}

#[derive(Debug)]
enum Verb {
    #[command(about = "Go", after_help = "It goes. It stops.")]
    Go,
}

fn name(verb: Verb) -> &'static str {
    match verb {
        Verb::Go => "go",
    }
}
"#;

    fn adds(name: &str, verb: &str) -> String {
        BEFORE
            .replace("one: u8,", &format!("one: u8,\n    {name}: u8,"))
            .replace("one: 1", &format!("one: 1, {name}: 2"))
            .replace(
                "impl Set {\n",
                &format!("impl Set {{\n    fn {name}(&self) -> u8 {{ self.{name} }}\n\n"),
            )
            .replace("    Go,\n", &format!("    Go,\n    {verb},\n"))
            .replace(
                "\"go\",\n",
                &format!("\"go\",\n        Verb::{verb} => \"{name}\",\n"),
            )
            .replace("It goes. ", &format!("It goes. The {name} goes too. "))
            .replace("use a::B;", &format!("use a::{{B, {verb}}};"))
    }

    #[test]
    fn what_each_side_added_to_every_kind_of_list_is_kept_base_first() -> io::Result<()> {
        let merged = by_name(BEFORE, &adds("two", "Two"), &adds("three", "Three"))?;
        let merged = merged.unwrap_or_default();
        for kept in [
            "{ one : u8 , two : u8 , three : u8 }",
            "Set { one : 1 , two : 2 , three : 2 }",
            "fn two ( & self ) -> u8 { self . two } fn three ( & self )",
            "Go , Two , Three }",
            "Verb : : Two => \"two\" , Verb : : Three => \"three\"",
            "\"It goes. The two goes too. The three goes too. It stops.\"",
        ] {
            let kept = kept.replace("- >", "->");
            let found = merged.replace("- >", "->").replace("= >", "=>");
            assert!(found.contains(&kept), "{kept}\n{found}");
        }
        Ok(())
    }

    #[test]
    fn a_function_one_side_changed_and_one_the_other_added_above_it_are_both_there()
    -> io::Result<()> {
        assert_eq!(
            by_name(
                "fn run(a: u8) {}\n",
                "fn run(a: u8, b: u8) {}\n",
                "fn quick() {}\n\nfn run(a: u8) {}\n",
            )?,
            Some(spaced("fn quick() {}\n\nfn run(a: u8, b: u8) {}\n"))
        );
        Ok(())
    }

    #[test]
    fn a_change_that_is_more_than_an_addition_is_left_to_the_session() -> io::Result<()> {
        for (what, ancestor, base, pr) in [
            (
                "one name added twice",
                "fn a() {}\n",
                "fn a() {}\nfn b() { one() }\n",
                "fn a() {}\nfn b() { two() }\n",
            ),
            (
                "one trait written for one type twice",
                "struct A;\n",
                "struct A;\nimpl fmt::Display for A { fn a() {} }\n",
                "struct A;\nimpl Display for A { fn b() {} }\n",
            ),
            (
                "one function given two new names",
                "fn a() {}\n",
                "fn b() {}\n",
                "fn c() {}\n",
            ),
            (
                "a function one side removed and the other changed",
                "fn a() {}\nfn b() {}\n",
                "fn b() {}\n",
                "fn a() { one() }\nfn b() {}\n",
            ),
            (
                "statements, whose order matters",
                "fn a() {\n    one();\n}\n",
                "fn a() {\n    one();\n    two();\n}\n",
                "fn a() {\n    one();\n    three();\n}\n",
            ),
            (
                "entries of a list whose order may matter",
                "const L: &[u8] = &[\n    1,\n];\n",
                "const L: &[u8] = &[\n    1,\n    2,\n];\n",
                "const L: &[u8] = &[\n    1,\n    3,\n];\n",
            ),
            (
                "arms with a guard, whose order matters",
                "fn a(n: u8) {\n    match n {\n        0 => {}\n        _ => {}\n    }\n}\n",
                "fn a(n: u8) {\n    match n {\n        0 => {}\n        n if n > 1 => {}\n        _ => {}\n    }\n}\n",
                "fn a(n: u8) {\n    match n {\n        0 => {}\n        n if n > 2 => {}\n        _ => {}\n    }\n}\n",
            ),
            (
                "text a program reads",
                "const S: &str = \"One. \";\n",
                "const S: &str = \"One. Two. \";\n",
                "const S: &str = \"One. Three. \";\n",
            ),
            (
                "a comment",
                "fn a() {}\n",
                "fn a() {}\n// why\nfn b() {}\n",
                "fn a() {}\nfn c() {}\n",
            ),
        ] {
            assert_eq!(by_name(ancestor, base, pr)?, None, "{what}");
        }
        Ok(())
    }
}
