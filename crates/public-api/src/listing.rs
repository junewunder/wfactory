use std::collections::{BTreeMap, BTreeSet};

use anyhow::bail;
use syn::visit::Visit;
use syn::{Attribute, Fields, Generics, ImplItem, Item, ItemImpl, Signature, TraitItem, Type};

use crate::api::{Api, Found, Place, declared, implementor, is_public, names_of, only_in_tests};
use crate::mentions::Mentions;
use crate::names::{DISPLAY, ERROR, Names};
use crate::shape;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Mark {
    Open,
    Const,
    Required,
    Unnamed,
}

impl Mark {
    const ALL: [Mark; 4] = [Mark::Open, Mark::Const, Mark::Required, Mark::Unnamed];

    fn text(self) -> &'static str {
        match self {
            Mark::Open => ", open",
            Mark::Const => ", const",
            Mark::Required => ", required",
            Mark::Unnamed => ", unnamed",
        }
    }
}

const HEADER: &str = "\
# What a factory built on wf can name. cargo xtask api writes this file.
# A type is written by the name wf exports it by, one wf does not export by where it is declared, and one from outside by where it is imported from.
# open: a factory can write the struct or variant out field by field, or match every variant of the enum.
# const: a factory can call it in a constant.
# required: a factory's own implementation of the trait has to have it.
# unnamed: wf does not export it but hands it out, so a factory can use its members. It is listed by where it is declared.
# same: a further name wf exports a type by. What mentions the type is written with the name after \"as\".
# in impl: the line that opens the block a method or constant stands in, which says for which forms of the type it exists.
";

pub const UNSEEN: &str = "a new rule behind the same signature, the value of a constant, the bounds of a trait's implementation, whether a type is still Send or Sync, what a macro writes, and what changed in a crate from outside this workspace";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Name {
    kind: String,
    path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Shape {
    text: String,
    marks: BTreeSet<Mark>,
}

impl Shape {
    fn of(text: impl Into<String>) -> Shape {
        Shape {
            text: text.into(),
            marks: BTreeSet::new(),
        }
    }

    fn marked(mut self, mark: Mark, holds: bool) -> Shape {
        if holds {
            self.marks.insert(mark);
        }
        self
    }

    fn is(&self, mark: Mark) -> bool {
        self.marks.contains(&mark)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    items: BTreeMap<Name, Shape>,
    mentioned_as: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Break {
    pub path: String,
    pub what: String,
}

impl Break {
    pub fn is_named_in(&self, note: &str) -> bool {
        let words: Vec<&str> = note.split(|c: char| !is_in_a_name(c)).collect();
        self.path
            .split(|c: char| !is_in_a_path(c))
            .flat_map(without_modules)
            .filter(|name| !name.is_empty() && !name.bytes().all(|byte| byte.is_ascii_digit()))
            .all(|name| name == "as" || words.contains(&name))
    }
}

fn without_modules(path: &str) -> Vec<&str> {
    let names: Vec<&str> = path.split("::").collect();
    let first_type = names
        .iter()
        .position(|name| name.starts_with(char::is_uppercase));
    names[first_type.unwrap_or(0)..].to_vec()
}

fn is_in_a_path(c: char) -> bool {
    is_in_a_name(c) || c == ':'
}

fn is_in_a_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Listing {
    pub fn of(api: &Api) -> anyhow::Result<Listing> {
        let mut reading = Reading {
            api,
            implementations: implementations(api),
            awaited: Vec::new(),
            exported: Vec::new(),
            called: BTreeMap::new(),
            handed_out: BTreeMap::new(),
            listing: Listing::default(),
        };
        reading.module(&Place::root(&api.exporter), "", &mut Vec::new())?;
        reading.name_the_exported();
        reading.implementations_for_types_from_outside();
        reading.exported_items()?;
        reading.handed_out_items()?;
        reading.further_names();
        Ok(reading.listing)
    }

    pub fn text(&self) -> String {
        let mut text = format!("{HEADER}# This listing does not see {UNSEEN}.\n");
        for (name, shape) in &self.items {
            text.push_str(&format!("{} {}{}", name.kind, name.path, shape.text));
            for mark in &shape.marks {
                text.push_str(mark.text());
            }
            text.push('\n');
        }
        for (further, mentioned) in &self.mentioned_as {
            text.push_str(&format!("{SAME} {further}{AS}{mentioned}\n"));
        }
        text
    }

    pub fn parse(text: &str) -> anyhow::Result<Listing> {
        let mut listing = Listing::default();
        for line in text.lines().filter(|line| !line.starts_with('#')) {
            let Some((kind, mut item)) = line.split_once(' ') else {
                bail!("{line:?} lists no item");
            };
            if kind == SAME {
                let Some((further, mentioned)) = item.split_once(AS) else {
                    bail!("{line:?} does not say which type it names");
                };
                listing
                    .mentioned_as
                    .insert(further.to_owned(), mentioned.to_owned());
                continue;
            }
            let mut marks = BTreeSet::new();
            for mark in Mark::ALL.into_iter().rev() {
                if let Some(unmarked) = item.strip_suffix(mark.text()) {
                    item = unmarked;
                    marks.insert(mark);
                }
            }
            let end = if kind == IMPLEMENTATION {
                Some(item.len())
            } else if item.starts_with('<') {
                item.find(" = ")
            } else {
                item.find(|c: char| !is_in_a_path(c))
            };
            let path = item[..end.unwrap_or(item.len())].trim_end_matches(':');
            let text = item[path.len()..].to_owned();
            listing.add(kind, path, Shape { text, marks })?;
        }
        Ok(listing)
    }

    pub fn calls_that_hand_back(&self, owner: &str) -> BTreeSet<&str> {
        self.items
            .iter()
            .filter(|(name, _)| name.kind == "fn")
            .filter_map(|(name, shape)| {
                let (of, method) = name.path.rsplit_once("::")?;
                let (takes, returns) = shape.text.rsplit_once(") -> ")?;
                let returns = returns.split(", in impl").next()?;
                let hands_back = returns
                    .split(|c: char| !is_in_a_name(c))
                    .any(|word| word == owner || word == "Self");
                (of == owner && takes.contains("(self") && hands_back).then_some(method)
            })
            .collect()
    }

    pub fn breaks_since(&self, before: &Listing) -> Vec<Break> {
        let before = &before.with_moves_to(self);
        let mut breaks = Vec::new();
        for (name, was) in &before.items {
            let what = match self.items.get(name) {
                None if was.is(Mark::Unnamed) || self.lost_a_type_of(name, before) => continue,
                None => String::from("is gone"),
                Some(is) if is.text != was.text => format!(
                    "was `{}{}` and is `{}{}`",
                    name.path, was.text, name.path, is.text
                ),
                Some(is) if was.is(Mark::Open) && !is.is(Mark::Open) => {
                    String::from(match name.kind.as_str() {
                        "enum" => "can no longer be matched without a wildcard",
                        _ => "can no longer be written out field by field",
                    })
                }
                Some(is) if was.is(Mark::Const) && !is.is(Mark::Const) => {
                    String::from("is no longer const, so a constant cannot call it")
                }
                Some(is)
                    if is.is(Mark::Required)
                        && !was.is(Mark::Required)
                        && before.names_the_owner_of(name) =>
                {
                    String::from("lost its default, so an implementation has to have it")
                }
                Some(_) => continue,
            };
            breaks.push(name.breaks(what));
        }
        for (name, is) in &self.items {
            if before.items.contains_key(name) {
                continue;
            }
            let owner_was_open = before
                .owner_of(name)
                .is_some_and(|owner| owner.is(Mark::Open));
            let what = match name.kind.as_str() {
                "field" if owner_was_open => {
                    "is a new field, and a factory that writes its owner out has to set it"
                }
                "variant" if owner_was_open => {
                    "is a new variant, and a factory that matches every variant has to handle it"
                }
                _ if is.is(Mark::Required) && before.names_the_owner_of(name) => {
                    "is new without a default, and a factory's own implementation has to have it"
                }
                _ => continue,
            };
            breaks.push(name.breaks(String::from(what)));
        }
        breaks
    }

    fn with_moves_to(&self, after: &Listing) -> Listing {
        let mut moved = self.with_mentions_as_in(after);
        let is_new = |name: &&Name| name.is_a_type() && !self.has_a_type_at(&name.path);
        for (name, shape) in &self.items {
            if !name.is_a_type() || after.has_a_type_at(&name.path) {
                continue;
            }
            let was = &name.path;
            let moves = if shape.is(Mark::Unnamed) {
                Moves::Whole
            } else {
                Moves::Mentions
            };
            let new_place = after
                .items
                .keys()
                .filter(is_new)
                .filter(|new| !moved.has_a_type_at(&new.path))
                .filter(|new| new.last() == name.last() || moved.is_kept_as(was, &new.path, after))
                .min_by_key(|new| {
                    let moved = moved.moved(was, &new.path, Moves::Whole);
                    moved.differences_from(after)
                });
            if let Some(new_place) = new_place {
                moved = moved.moved(was, &new_place.path, moves);
            }
        }
        moved
    }

    fn with_mentions_as_in(&self, after: &Listing) -> Listing {
        let mut written = self.clone();
        for name in self.items.keys().filter(|name| name.is_a_type()) {
            let was = &name.path;
            if let Some(is) = self.mention_in(after, was)
                && is != was
            {
                written = written.moved(was, is, Moves::Mentions);
            }
        }
        written
    }

    fn mention_in<'l>(&'l self, after: &'l Listing, was: &'l str) -> Option<&'l str> {
        let further = self
            .mentioned_as
            .iter()
            .filter(|(_, mentioned)| *mentioned == was)
            .map(|(further, _)| further.as_str());
        let kept = std::iter::once(was)
            .chain(further)
            .find(|name| after.has_a_type_at(name))?;
        Some(after.mentioned_as.get(kept).map_or(kept, String::as_str))
    }

    fn moved(&self, was: &str, is: &str, moves: Moves) -> Listing {
        let items = self.items.iter();
        Listing {
            items: items
                .map(|(name, shape)| {
                    let stays = moves == Moves::Mentions && name.belongs_to(was);
                    let name = Name {
                        kind: name.kind.clone(),
                        path: if stays {
                            name.with_its_owner_kept(was, is)
                        } else {
                            with_the_type_moved(&name.path, was, is)
                        },
                    };
                    let shape = Shape {
                        text: with_the_type_moved(&shape.text, was, is),
                        marks: shape.marks.clone(),
                    };
                    (name, shape)
                })
                .collect(),
            mentioned_as: self.mentioned_as.clone(),
        }
    }

    fn is_kept_as(&self, was: &str, is: &str, after: &Listing) -> bool {
        self.items.iter().all(|(name, shape)| {
            let path = with_the_type_moved(&name.path, was, is);
            let text = with_the_type_moved(&shape.text, was, is);
            let untouched = path == name.path && text == shape.text;
            let moved = Name {
                kind: name.kind.clone(),
                path,
            };
            untouched || after.items.get(&moved).is_some_and(|is| is.text == text)
        })
    }

    fn differences_from(&self, after: &Listing) -> usize {
        let same = |(name, shape): &(&Name, &Shape)| {
            after
                .items
                .get(name)
                .is_some_and(|is| is.text == shape.text)
        };
        self.items.iter().filter(|item| !same(item)).count()
    }

    fn has_a_type_at(&self, path: &str) -> bool {
        self.type_at(path).is_some()
    }

    fn type_at(&self, path: &str) -> Option<&Shape> {
        TYPES.iter().find_map(|kind| {
            self.items.get(&Name {
                kind: String::from(*kind),
                path: path.to_owned(),
            })
        })
    }

    fn lost_a_type_of(&self, name: &Name, before: &Listing) -> bool {
        if name.owner_path().is_some()
            && before.owner_of(name).is_some()
            && self.owner_of(name).is_none()
        {
            return true;
        }
        name.kind == IMPLEMENTATION
            && paths_in(&name.path).any(|path| {
                before
                    .type_at(path)
                    .is_some_and(|was| was.is(Mark::Unnamed))
                    && !self.has_a_type_at(path)
            })
    }

    fn names_the_owner_of(&self, name: &Name) -> bool {
        self.owner_of(name)
            .is_some_and(|owner| !owner.is(Mark::Unnamed))
    }

    fn owner_of(&self, name: &Name) -> Option<&Shape> {
        let owner = name.owner_path()?;
        self.type_at(owner).or_else(|| {
            self.items.get(&Name {
                kind: String::from("variant"),
                path: owner.to_owned(),
            })
        })
    }

    fn add(&mut self, kind: &str, path: &str, shape: Shape) -> anyhow::Result<()> {
        let name = Name {
            kind: kind.to_owned(),
            path: path.to_owned(),
        };
        match self.items.get(&name) {
            Some(_) if kind == IMPLEMENTATION => bail!(
                "{kind} {path} would be listed twice, and nothing would tell when one of the two is removed: write one implementation, or name the types they differ in apart"
            ),
            Some(listed) if *listed != shape => bail!(
                "{kind} {path} would be listed twice, as `{}` and as `{}`: give one of the two another name",
                listed.text,
                shape.text
            ),
            _ => {
                self.items.insert(name, shape);
                Ok(())
            }
        }
    }
}

const IMPLEMENTATION: &str = "impl";
const SAME: &str = "same";
const AS: &str = " as ";
const TYPES: [&str; 4] = ["struct", "enum", "trait", "type"];

impl Name {
    fn is_a_type(&self) -> bool {
        TYPES.contains(&self.kind.as_str()) && self.owner_path().is_none()
    }

    fn last(&self) -> &str {
        self.path
            .rsplit_once("::")
            .map_or(self.path.as_str(), |(_, last)| last)
    }

    fn belongs_to(&self, owner: &str) -> bool {
        self.owner_path() == Some(owner)
            || self.kind != IMPLEMENTATION
                && self
                    .path
                    .strip_prefix(owner)
                    .is_some_and(|after| after.is_empty() || after.starts_with("::"))
    }

    fn with_its_owner_kept(&self, was: &str, is: &str) -> String {
        if self.kind == IMPLEMENTATION {
            if let Some((implemented, owner)) = self.path.split_once(" for ") {
                return format!("{} for {owner}", with_the_type_moved(implemented, was, is));
            }
        } else if let Some((owner, implemented)) = self.path.split_once(AS) {
            return format!("{owner}{AS}{}", with_the_type_moved(implemented, was, is));
        }
        self.path.clone()
    }

    fn owner_path(&self) -> Option<&str> {
        if self.kind == IMPLEMENTATION {
            return self.path.split_once(" for ").map(|(_, owner)| owner);
        }
        if let Some(implementor) = self.path.strip_prefix('<') {
            return implementor.split_once(AS).map(|(owner, _)| owner);
        }
        let (owner, _) = self.path.rsplit_once("::")?;
        owner
            .rsplit("::")
            .next()
            .is_some_and(|last| last.starts_with(char::is_uppercase))
            .then_some(owner)
    }

    fn breaks(&self, what: String) -> Break {
        Break {
            path: self.path.clone(),
            what,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Moves {
    Whole,
    Mentions,
}

fn paths_in(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !is_in_a_path(c))
        .map(|path| path.trim_matches(':'))
}

fn with_the_type_moved(text: &str, was: &str, is: &str) -> String {
    let mut moved = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(was) {
        let (before, after) = (&rest[..at], &rest[at + was.len()..]);
        moved.push_str(before);
        let is_whole = !moved.ends_with(is_in_a_path) && !after.starts_with(is_in_a_name);
        moved.push_str(if is_whole { is } else { was });
        rest = after;
    }
    moved + rest
}

#[derive(Clone)]
struct Implementation<'a> {
    from: Place,
    block: &'a ItemImpl,
}

#[derive(Default)]
struct Implementations<'a> {
    of: BTreeMap<Place, Vec<Implementation<'a>>>,
    for_types_from_outside: Vec<Implementation<'a>>,
}

fn implementations(api: &Api) -> Implementations<'_> {
    let mut found = Implementations::default();
    for (krate, modules) in &api.read {
        for (path, module) in modules {
            let from = Place {
                krate: krate.clone(),
                path: path.clone(),
            };
            for item in &module.items {
                let Item::Impl(block) = item else {
                    continue;
                };
                let implementation = Implementation {
                    from: from.clone(),
                    block,
                };
                let implementor =
                    implementor(block).and_then(|path| api.at_path(&from, &path, &mut Vec::new()));
                match implementor {
                    Some(Found::Item(place)) => {
                        found.of.entry(place).or_default().push(implementation);
                    }
                    _ => found.for_types_from_outside.push(implementation),
                }
            }
        }
    }
    found
}

struct Awaited<'a> {
    implemented: String,
    called: String,
    needs: BTreeSet<Place>,
    by: Option<Implementation<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reach {
    Exported,
    Aliased,
    HandedOut,
}

#[derive(Clone, Copy)]
struct Listed<'a> {
    called: &'a str,
    from: &'a Place,
    reach: Reach,
}

impl Listed<'_> {
    fn can_be_written(self) -> bool {
        self.reach != Reach::HandedOut
    }

    fn within(self, member: impl std::fmt::Display) -> String {
        format!("{}::{member}", self.called)
    }
}

struct Reading<'a> {
    api: &'a Api,
    implementations: Implementations<'a>,
    awaited: Vec<Awaited<'a>>,
    exported: Vec<(Place, String)>,
    called: BTreeMap<Place, String>,
    handed_out: BTreeMap<Place, Reach>,
    listing: Listing,
}

impl<'a> Reading<'a> {
    fn names<'n>(&'n self, from: &'n Place, generics: &Generics) -> Names<'n> {
        Names::new(self.api, &self.called, from).within(generics)
    }

    fn name_the_exported(&mut self) {
        let mut seen = BTreeSet::new();
        self.exported.retain(|export| seen.insert(export.clone()));
        let mut exported = self.exported.clone();
        exported.sort_by_key(|(place, called)| {
            let names: Vec<&str> = called.split("::").collect();
            let is_renamed = names.last().copied() != place.path.last().map(String::as_str);
            (names.len(), is_renamed, called.clone())
        });
        for (place, called) in exported {
            self.called.entry(place).or_insert(called);
        }
    }

    fn further_names(&mut self) {
        for (place, called) in &self.exported {
            if let Some(mentioned) = self.called.get(place)
                && mentioned != called
                && self.listing.has_a_type_at(called)
            {
                self.listing
                    .mentioned_as
                    .insert(called.clone(), mentioned.clone());
            }
        }
    }

    fn implementations_for_types_from_outside(&mut self) {
        let outside = std::mem::take(&mut self.implementations.for_types_from_outside);
        for by in outside {
            let Some((implemented, _)) = &by.block.trait_ else {
                continue;
            };
            let mut mentions = Mentions::within(&by.block.generics);
            mentions.visit_path(implemented);
            mentions.visit_type(&by.block.self_ty);
            let Ok(needs) = self.places(&by.from, &mentions) else {
                continue;
            };
            let names = self.names(&by.from, &by.block.generics);
            let awaited = Awaited {
                implemented: shape::path(&names, implemented),
                called: shape::ty(&names, &by.block.self_ty),
                needs,
                by: Some(by),
            };
            self.awaited.push(awaited);
        }
    }

    fn module(&mut self, at: &Place, prefix: &str, within: &mut Vec<Place>) -> anyhow::Result<()> {
        if within.contains(at) {
            return Ok(());
        }
        let api = self.api;
        let Some(module) = api
            .read
            .get(&at.krate)
            .and_then(|modules| modules.get(&at.path))
        else {
            bail!(
                "{}::{} is public, and its source was not read",
                at.krate,
                at.path.join("::")
            );
        };
        within.push(at.clone());
        for item in &module.items {
            if let Some((name, visibility)) = declared(item)
                && is_public(visibility)
            {
                let place = at.within(&name);
                let called = format!("{prefix}{name}");
                match item {
                    Item::Mod(_) => self.module(&place, &format!("{called}::"), within)?,
                    _ => self.exported.push((place, called)),
                }
            }
        }
        for used in module.uses.iter().filter(|used| used.public) {
            let path = used.path.join("::");
            let called = used.called.as_deref().unwrap_or("*");
            let called = format!("{prefix}{called}");
            match (
                api.at_path(at, &used.path, &mut Vec::new()),
                used.called.is_some(),
            ) {
                (Some(Found::Item(place)), true) => self.exported.push((place, called)),
                (Some(Found::Module(place)), true) => {
                    self.module(&place, &format!("{called}::"), within)?;
                }
                (Some(Found::Module(place)), false) => self.module(&place, prefix, within)?,
                (Some(Found::Outside(_)), true) => {
                    let shape = Shape::of(format!(" from {path}"));
                    self.listing.add("use", &called, shape)?;
                }
                _ => bail!(
                    "cannot list what `pub use {path}` makes public: export an item its crate declares outside a macro, by its name"
                ),
            }
        }
        within.pop();
        Ok(())
    }

    fn exported_items(&mut self) -> anyhow::Result<()> {
        for (place, called) in self.exported.clone() {
            self.item(&place, &called, Reach::Exported)?;
        }
        Ok(())
    }

    fn handed_out_items(&mut self) -> anyhow::Result<()> {
        let mut listed: BTreeSet<Place> = self
            .exported
            .iter()
            .map(|(place, _)| place.clone())
            .collect();
        loop {
            let next = self
                .handed_out
                .iter()
                .filter(|(place, _)| !listed.contains(place))
                .min_by_key(|(_, reach)| **reach)
                .map(|(place, reach)| (place.clone(), *reach));
            if let Some((place, reach)) = next {
                self.item(&place, &place.full(), reach)?;
                listed.insert(place);
                continue;
            }
            let (usable, awaited): (Vec<_>, Vec<_>) = std::mem::take(&mut self.awaited)
                .into_iter()
                .partition(|awaited| awaited.needs.is_subset(&listed));
            self.awaited = awaited;
            if usable.is_empty() {
                return Ok(());
            }
            for usable in usable {
                self.implements(usable)?;
            }
        }
    }

    fn follow(
        &mut self,
        from: &Place,
        generics: &Generics,
        look: impl FnOnce(&mut Mentions),
    ) -> anyhow::Result<()> {
        let mut mentions = Mentions::default();
        mentions.visit_generics(generics);
        look(&mut mentions);
        for path in mentions.of_items() {
            if let Some(place) = self.api.mentioned(from, path)? {
                self.hand_out(place, Reach::HandedOut);
            }
        }
        Ok(())
    }

    fn follow_alias(
        &mut self,
        listed: Listed<'_>,
        generics: &Generics,
        ty: &Type,
    ) -> anyhow::Result<()> {
        if listed.can_be_written()
            && let Type::Path(aliased) = ty
            && aliased.qself.is_none()
            && let Some(place) = self.api.mentioned(listed.from, &names_of(&aliased.path))?
        {
            self.hand_out(place, Reach::Aliased);
        }
        self.follow(listed.from, generics, |mentions| mentions.visit_type(ty))
    }

    fn hand_out(&mut self, place: Place, reach: Reach) {
        let known = self.handed_out.entry(place).or_insert(reach);
        *known = reach.min(*known);
    }

    fn item(&mut self, place: &Place, called: &str, reach: Reach) -> anyhow::Result<()> {
        let api = self.api;
        let declares = place.path.split_last().and_then(|(name, module)| {
            let item = api
                .read
                .get(&place.krate)?
                .get(module)?
                .items
                .iter()
                .find(|item| declared(item).is_some_and(|(declared, _)| declared == *name))?;
            let from = Place {
                krate: place.krate.clone(),
                path: module.to_vec(),
            };
            Some((item, from))
        });
        let Some((item, from)) = declares else {
            bail!("{called} is public, and its declaration was not found");
        };
        let listed = Listed {
            called,
            from: &from,
            reach,
        };
        let marked = |text: String| Shape::of(text).marked(Mark::Unnamed, reach != Reach::Exported);
        match item {
            Item::Const(item) => {
                self.constant(listed, called, &item.generics, &item.ty, "")?;
            }
            Item::Static(item) => {
                let names = self.names(&from, &Generics::default());
                let shape = marked(format!(": {}", shape::ty(&names, &item.ty)));
                self.listing.add("static", called, shape)?;
                self.follow(&from, &Generics::default(), |mentions| {
                    mentions.visit_type(&item.ty);
                })?;
            }
            Item::Fn(item) => {
                let shape = self.signature(listed, &Generics::default(), &item.sig, "");
                self.function(listed, called, &Generics::default(), &item.sig, shape)?;
            }
            Item::Type(item) => {
                let names = self.names(&from, &item.generics);
                let (parameters, _) = shape::generics(&names, &item.generics);
                let shape = marked(format!("{parameters} = {}", shape::ty(&names, &item.ty)));
                self.listing.add("type", called, shape)?;
                self.follow_alias(listed, &item.generics, &item.ty)?;
            }
            Item::Struct(item) => {
                let open = listed.can_be_written()
                    && !is_non_exhaustive(&item.attrs)
                    && item.fields.iter().all(|field| is_public(&field.vis));
                let names = self.names(&from, &item.generics);
                let shape = marked(shape::declaration(&names, &item.generics, None));
                self.listing
                    .add("struct", called, shape.marked(Mark::Open, open))?;
                self.fields(listed, called, &item.generics, &item.fields, false)?;
                self.derives(listed, &item.attrs, has_a_message(&item.attrs))?;
            }
            Item::Enum(item) => {
                let open = listed.can_be_written() && !is_non_exhaustive(&item.attrs);
                let names = self.names(&from, &item.generics);
                let shape = marked(shape::declaration(&names, &item.generics, None));
                self.listing
                    .add("enum", called, shape.marked(Mark::Open, open))?;
                for variant in &item.variants {
                    let path = listed.within(&variant.ident);
                    let kind_of_fields = match variant.fields {
                        Fields::Named(_) => " {}",
                        Fields::Unnamed(_) => "()",
                        Fields::Unit => "",
                    };
                    let open = listed.can_be_written() && !is_non_exhaustive(&variant.attrs);
                    let shape = Shape::of(kind_of_fields).marked(Mark::Open, open);
                    self.listing.add("variant", &path, shape)?;
                    self.fields(listed, &path, &item.generics, &variant.fields, true)?;
                }
                let mut attributes = item.variants.iter().map(|variant| &variant.attrs);
                let is_displayed =
                    has_a_message(&item.attrs) || attributes.any(|of| has_a_message(of));
                self.derives(listed, &item.attrs, is_displayed)?;
            }
            Item::Trait(item) => {
                let names = self.names(&from, &item.generics);
                let bounds = Some(&item.supertraits);
                let shape = marked(shape::declaration(&names, &item.generics, bounds));
                self.listing.add("trait", called, shape)?;
                self.follow(&from, &item.generics, |mentions| {
                    for bound in &item.supertraits {
                        mentions.visit_type_param_bound(bound);
                    }
                })?;
                self.trait_members(listed, &item.generics, &item.items)?;
            }
            _ => bail!("{called} is public, and of a kind the listing does not know"),
        }
        self.implementations_of(place, listed)
    }

    fn constant(
        &mut self,
        listed: Listed<'_>,
        path: &str,
        generics: &Generics,
        ty: &Type,
        opening: &str,
    ) -> anyhow::Result<()> {
        let shape = Shape::of(format!(
            ": {}{opening}",
            shape::constant(&self.names(listed.from, generics), ty)
        ));
        self.listing.add("const", path, shape)?;
        self.follow(listed.from, generics, |mentions| mentions.visit_type(ty))
    }

    fn signature(
        &self,
        listed: Listed<'_>,
        generics: &Generics,
        signature: &Signature,
        opening: &str,
    ) -> Shape {
        let said = shape::signature(&self.names(listed.from, generics), signature);
        Shape::of(said + opening).marked(Mark::Const, signature.constness.is_some())
    }

    fn function(
        &mut self,
        listed: Listed<'_>,
        path: &str,
        generics: &Generics,
        signature: &Signature,
        shape: Shape,
    ) -> anyhow::Result<()> {
        self.listing.add("fn", path, shape)?;
        self.follow(listed.from, generics, |mentions| {
            mentions.visit_signature(signature);
        })
    }

    fn fields(
        &mut self,
        listed: Listed<'_>,
        owner: &str,
        generics: &Generics,
        fields: &Fields,
        all_public: bool,
    ) -> anyhow::Result<()> {
        for (at, field) in fields.iter().enumerate() {
            let ty = shape::ty(&self.names(listed.from, generics), &field.ty);
            if field.attrs.iter().any(|of| of.path().is_ident("from")) {
                let mut mentions = Mentions::within(generics);
                mentions.visit_type(&field.ty);
                self.awaited.push(Awaited {
                    implemented: format!("From<{ty}>"),
                    called: listed.called.to_owned(),
                    needs: self.places(listed.from, &mentions)?,
                    by: None,
                });
            }
            if all_public || is_public(&field.vis) {
                let name = field
                    .ident
                    .as_ref()
                    .map_or_else(|| at.to_string(), ToString::to_string);
                let shape = Shape::of(format!(": {ty}"));
                self.listing
                    .add("field", &format!("{owner}::{name}"), shape)?;
                self.follow(listed.from, generics, |mentions| {
                    mentions.visit_type(&field.ty);
                })?;
            }
        }
        Ok(())
    }

    fn places(&self, from: &Place, mentions: &Mentions) -> anyhow::Result<BTreeSet<Place>> {
        mentions
            .of_items()
            .filter_map(|path| self.api.mentioned(from, path).transpose())
            .collect()
    }

    fn derives(
        &mut self,
        listed: Listed<'_>,
        attributes: &[Attribute],
        is_displayed: bool,
    ) -> anyhow::Result<()> {
        let mut derived = Vec::new();
        for attribute in attributes {
            if attribute.path().is_ident("derive") {
                attribute.parse_nested_meta(|derive| {
                    derived.push(names_of(&derive.path));
                    Ok(())
                })?;
            }
        }
        for derive in derived {
            let names = self.names(listed.from, &Generics::default());
            let implemented = names.derived(&derive);
            let display = (implemented == ERROR && is_displayed).then(|| String::from(DISPLAY));
            for implemented in std::iter::once(implemented).chain(display) {
                self.lists_implementation(&implemented, listed.called)?;
            }
        }
        Ok(())
    }

    fn lists_implementation(&mut self, implemented: &str, called: &str) -> anyhow::Result<()> {
        let path = format!("{implemented} for {called}");
        self.listing.add(IMPLEMENTATION, &path, Shape::of(""))
    }

    fn trait_members(
        &mut self,
        listed: Listed<'_>,
        generics: &Generics,
        members: &[TraitItem],
    ) -> anyhow::Result<()> {
        let required = |has_default: bool| listed.can_be_written() && !has_default;
        for member in members {
            let names = self.names(listed.from, generics);
            match member {
                TraitItem::Fn(member)
                    if listed.can_be_written() || member.sig.receiver().is_some() =>
                {
                    let path = listed.within(&member.sig.ident);
                    let shape = self
                        .signature(listed, generics, &member.sig, "")
                        .marked(Mark::Required, required(member.default.is_some()));
                    self.function(listed, &path, generics, &member.sig, shape)?;
                }
                TraitItem::Const(member) if listed.can_be_written() => {
                    let shape = Shape::of(format!(": {}", shape::constant(&names, &member.ty)))
                        .marked(Mark::Required, required(member.default.is_some()));
                    self.listing
                        .add("const", &listed.within(&member.ident), shape)?;
                    self.follow(listed.from, generics, |mentions| {
                        mentions.visit_type(&member.ty);
                    })?;
                }
                TraitItem::Type(member) => {
                    let text = shape::declaration(&names, &member.generics, Some(&member.bounds));
                    let shape =
                        Shape::of(text).marked(Mark::Required, required(member.default.is_some()));
                    self.listing
                        .add("type", &listed.within(&member.ident), shape)?;
                    self.follow(listed.from, generics, |mentions| {
                        mentions.visit_generics(&member.generics);
                        for bound in &member.bounds {
                            mentions.visit_type_param_bound(bound);
                        }
                    })?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn implementations_of(&mut self, place: &Place, listed: Listed<'_>) -> anyhow::Result<()> {
        for by in self
            .implementations
            .of
            .get(place)
            .cloned()
            .unwrap_or_default()
        {
            let block = by.block;
            let listed = Listed {
                from: &by.from,
                ..listed
            };
            if let Some((implemented, _)) = &block.trait_ {
                self.awaits(implemented, listed.called, by.clone())?;
                continue;
            }
            let names = self.names(&by.from, &block.generics);
            let opening = format!(", in {}", shape::opening(&names, block));
            for member in &block.items {
                match member {
                    ImplItem::Fn(member)
                        if is_public(&member.vis)
                            && !only_in_tests(&member.attrs)
                            && (listed.can_be_written() || member.sig.receiver().is_some()) =>
                    {
                        let path = listed.within(&member.sig.ident);
                        let shape = self.signature(listed, &block.generics, &member.sig, &opening);
                        self.function(listed, &path, &block.generics, &member.sig, shape)?;
                    }
                    ImplItem::Const(member)
                        if is_public(&member.vis)
                            && !only_in_tests(&member.attrs)
                            && listed.can_be_written() =>
                    {
                        let path = listed.within(&member.ident);
                        self.constant(listed, &path, &block.generics, &member.ty, &opening)?;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn awaits(
        &mut self,
        implemented: &syn::Path,
        called: &str,
        by: Implementation<'a>,
    ) -> anyhow::Result<()> {
        let mut needs = Mentions::within(&by.block.generics);
        needs.visit_path(implemented);
        let names = names_of(implemented);
        let converts = ["From", "TryFrom"].map(Some);
        let needs = if converts.contains(&names.last().map(String::as_str)) {
            self.places(&by.from, &needs)?
        } else {
            for segment in &implemented.segments {
                self.follow(&by.from, &by.block.generics, |mentions| {
                    mentions.visit_path_arguments(&segment.arguments);
                })?;
            }
            self.api.mentioned(&by.from, &names)?.into_iter().collect()
        };
        self.awaited.push(Awaited {
            implemented: shape::path(&self.names(&by.from, &by.block.generics), implemented),
            called: called.to_owned(),
            needs,
            by: Some(by),
        });
        Ok(())
    }

    fn implements(&mut self, awaited: Awaited<'a>) -> anyhow::Result<()> {
        let Awaited {
            implemented,
            called,
            by,
            ..
        } = awaited;
        self.lists_implementation(&implemented, &called)?;
        let Some(Implementation { from, block }) = by else {
            return Ok(());
        };
        for member in &block.items {
            if let ImplItem::Type(member) = member {
                let path = format!("<{called} as {implemented}>::{}", member.ident);
                let ty = shape::ty(&self.names(&from, &block.generics), &member.ty);
                self.listing
                    .add("type", &path, Shape::of(format!(" = {ty}")))?;
                self.follow(&from, &block.generics, |mentions| {
                    mentions.visit_type(&member.ty);
                })?;
            }
        }
        Ok(())
    }
}

fn has_a_message(attributes: &[Attribute]) -> bool {
    attributes
        .iter()
        .any(|attribute| attribute.path().is_ident("error"))
}

fn is_non_exhaustive(attributes: &[Attribute]) -> bool {
    attributes
        .iter()
        .any(|attribute| attribute.path().is_ident("non_exhaustive"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESK: &str = "
        mod hidden;
        pub mod open { pub fn door(width: u8) {} pub const fn close() {} pub struct Hall; }
        pub use hidden::{Desk, Lamp, Mood, Sits};
        pub use jiff::Span;
        pub const LEGS: u8 = 4;
    ";
    const HIDDEN: &str = "
        #[derive(Clone)] pub struct Desk { pub legs: u8, pub lamp: Option<crate::hidden::Lamp> }
        impl Desk { pub fn new(legs: u8) -> Desk { todo!() } fn oil(&self) {} }
        pub struct Lamp { pub on: bool, bulb: u8 }
        pub enum Mood { Glad, Sad { why: String } }
        pub trait Sits: Send + Sync { type Seat: Clone; fn sit(&self); fn rise(&self) {} }
        pub struct Unseen { pub legs: u8 }
    ";

    fn listing(front: &str, hidden: &str) -> Listing {
        let crates = tempfile::tempdir().unwrap();
        let source = crates.path().join("front/src");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("lib.rs"), front).unwrap();
        std::fs::write(source.join("hidden.rs"), hidden).unwrap();
        Listing::of(&Api::of(crates.path(), "front").unwrap()).unwrap()
    }

    fn broken_in(front: &str, hidden: &str, from: &str, to: &str) -> Vec<String> {
        assert!(front.contains(from) || hidden.contains(from), "{from}");
        let after = listing(&front.replace(from, to), &hidden.replace(from, to));
        after
            .breaks_since(&listing(front, hidden))
            .into_iter()
            .map(|broken| broken.path)
            .collect()
    }

    fn broken_by(from: &str, to: &str) -> Vec<String> {
        broken_in(DESK, HIDDEN, from, to)
    }

    const SHOP: &str = "
        mod hidden;
        pub use hidden::{Shop, Till};
        pub fn open_at(hour: u8) -> Result<Shop, hidden::Shut> { todo!() }
    ";
    const BEHIND: &str = "
        pub struct Shop { pub keys: Vec<Keys>, safe: Safe }
        impl Shop {
            pub fn stock(&self) -> &crate::hidden::Stock { todo!() }
            pub fn sort<Safe: Sorts>(&self, by: Safe) {}
        }
        #[derive(Clone)] pub struct Stock { pub lamps: u8, pub from: Maker }
        impl Stock { pub fn new() -> Stock { todo!() } pub fn count(&self) -> u8 { 0 } }
        pub struct Maker { pub name: String, secret: u8 }
        pub struct Keys(pub u8);
        pub struct Safe { pub code: u8 }
        pub enum Shut { Holiday, Night { until: u8 } }
        pub trait Sorts { fn before(&self) -> bool; }
        pub type Till = Drawer;
        pub struct Drawer { pub coins: u8 }
        impl std::str::FromStr for Shop { type Err = Unread; fn from_str(_: &str) -> Result<Shop, Unread> { todo!() } }
        pub struct Unread { pub line: u8 }
    ";

    #[test]
    fn a_type_that_is_handed_out_but_not_exported_is_listed_with_its_members() {
        let shop = listing(SHOP, BEHIND);
        let text = shop.text();
        let handed_out: Vec<&str> = text
            .lines()
            .filter(|line| {
                line.contains(" for front::")
                    || line
                        .split_once(' ')
                        .is_some_and(|(_, item)| item.starts_with("front::"))
            })
            .collect();
        assert_eq!(
            handed_out,
            [
                "enum front::hidden::Shut, unnamed",
                "field front::hidden::Drawer::coins: u8",
                "field front::hidden::Keys::0: u8",
                "field front::hidden::Maker::name: String",
                "field front::hidden::Shut::Night::until: u8",
                "field front::hidden::Stock::from: front::hidden::Maker",
                "field front::hidden::Stock::lamps: u8",
                "field front::hidden::Unread::line: u8",
                "fn front::hidden::Sorts::before(&self) -> bool",
                "fn front::hidden::Stock::count(&self) -> u8, in impl front::hidden::Stock",
                "impl Clone for front::hidden::Stock",
                "struct front::hidden::Drawer, open, unnamed",
                "struct front::hidden::Keys, unnamed",
                "struct front::hidden::Maker, unnamed",
                "struct front::hidden::Stock, unnamed",
                "struct front::hidden::Unread, unnamed",
                "trait front::hidden::Sorts, unnamed",
                "variant front::hidden::Shut::Holiday",
                "variant front::hidden::Shut::Night {}",
            ]
        );
        assert!(text.contains("type <Shop as std::str::FromStr>::Err = front::hidden::Unread"));
        assert_eq!(Listing::parse(&text).unwrap(), shop);
    }

    #[test]
    fn a_member_lost_from_a_type_that_is_not_exported_is_named_and_a_new_one_is_not() {
        for (from, to, broken) in [
            ("pub lamps: u8, ", "", "front::hidden::Stock::lamps"),
            ("pub lamps: u8", "lamps: u8", "front::hidden::Stock::lamps"),
            (
                "pub lamps: u8",
                "pub lamps: u16",
                "front::hidden::Stock::lamps",
            ),
            (
                "count(&self)",
                "count(&self, all: bool)",
                "front::hidden::Stock::count",
            ),
            (
                "pub name: String",
                "pub name: u8",
                "front::hidden::Maker::name",
            ),
            ("Keys(pub u8)", "Keys(pub u16)", "front::hidden::Keys::0"),
            ("Holiday, ", "", "front::hidden::Shut::Holiday"),
            (
                "before(&self) -> bool",
                "before(&self) -> u8",
                "front::hidden::Sorts::before",
            ),
            ("line: u8", "line: u16", "front::hidden::Unread::line"),
            (
                "pub coins: u8",
                "pub coins: u8, pub notes: u8",
                "front::hidden::Drawer::notes",
            ),
            (
                "type Err = Unread",
                "type Err = String",
                "<Shop as std::str::FromStr>::Err",
            ),
        ] {
            let found = broken_in(SHOP, BEHIND, from, to);
            assert!(
                found.contains(&String::from(broken)),
                "{from} -> {to}: {found:?}"
            );
        }
        for (from, to) in [
            ("pub lamps: u8", "pub lamps: u8, pub desks: u8"),
            ("Holiday, ", "Holiday, Strike, "),
            ("Stock { pub fn new() ->", "Stock { pub fn made() ->"),
            ("bool; }", "bool; fn after(&self) -> bool; }"),
            ("Safe { pub code: u8 }", "Safe { pub code: u16 }"),
            (
                "pub use hidden::{Shop,",
                "pub use hidden::{Shop, Stock, Sorts, Shut,",
            ),
        ] {
            let found = broken_in(SHOP, BEHIND, from, to);
            assert_eq!(found, Vec::<String>::new(), "{from} -> {to}");
        }
    }

    #[test]
    fn a_type_that_is_not_exported_may_move_and_must_keep_its_members_there() {
        let moved = |stock: &str| {
            let behind = BEHIND
                .replace("#[derive(Clone)] pub struct Stock { pub lamps: u8, pub from: Maker }", "pub use crate::back::Stock;")
                .replace("impl Stock { pub fn new() -> Stock { todo!() } pub fn count(&self) -> u8 { 0 } }", "");
            let shop = format!("mod back {{ use crate::hidden::Maker; {stock} }} {SHOP}");
            let after = listing(
                &shop,
                &behind.replace("crate::hidden::Stock", "crate::back::Stock"),
            );
            let breaks = after.breaks_since(&listing(SHOP, BEHIND));
            breaks
                .into_iter()
                .map(|broken| broken.path)
                .collect::<Vec<_>>()
        };
        let stock = "#[derive(Clone)] pub struct Stock { pub lamps: u8, pub from: Maker } impl Stock { pub fn count(&self) -> u8 { 0 } }";
        assert_eq!(moved(stock), Vec::<String>::new());
        assert_eq!(
            moved(&stock.replace("pub lamps: u8, ", "")),
            ["front::back::Stock::lamps"]
        );
    }

    #[test]
    fn what_handed_a_type_out_is_named_when_it_hands_out_another_of_that_name() {
        let stock = "pub fn stock(&self) -> &crate::hidden::Stock { todo!() }";
        assert_eq!(broken_in(SHOP, BEHIND, stock, ""), ["Shop::stock"]);
        assert_eq!(
            broken_in(SHOP, BEHIND, "&crate::hidden::Stock", "&jiff::Stock"),
            ["Shop::stock"]
        );
    }

    #[test]
    fn a_type_that_stops_being_exported_is_named_though_it_is_still_handed_out() {
        assert_eq!(broken_by("Desk, Lamp,", "Desk,"), ["Lamp"]);
    }

    #[test]
    fn two_types_of_one_name_are_listed_apart() {
        let shop = "mod hidden; mod back { pub struct Shut { pub why: u8 } } pub fn shut() -> back::Shut { todo!() } pub fn close() -> hidden::Shut { todo!() }";
        let text = listing(shop, "pub struct Shut { pub since: u8 }").text();
        assert!(
            text.contains("field front::back::Shut::why: u8\n"),
            "{text}"
        );
        assert!(
            text.contains("field front::hidden::Shut::since: u8\n"),
            "{text}"
        );
    }

    #[test]
    fn the_listing_holds_what_is_exported_and_reads_back_as_it_was_written() {
        let desk = listing(DESK, HIDDEN);
        let text = desk.text();
        let lines: Vec<&str> = text.lines().filter(|line| !line.starts_with('#')).collect();
        assert_eq!(
            lines,
            [
                "const LEGS: u8",
                "enum Mood, open",
                "field Desk::lamp: Option<Lamp>",
                "field Desk::legs: u8",
                "field Lamp::on: bool",
                "field Mood::Sad::why: String",
                "fn Desk::new(u8) -> Desk, in impl Desk",
                "fn Sits::rise(&self)",
                "fn Sits::sit(&self), required",
                "fn open::close(), const",
                "fn open::door(u8)",
                "impl Clone for Desk",
                "struct Desk, open",
                "struct Lamp",
                "struct open::Hall, open",
                "trait Sits: Send + Sync",
                "type Sits::Seat: Clone, required",
                "use Span from jiff::Span",
                "variant Mood::Glad, open",
                "variant Mood::Sad {}, open",
            ]
        );
        assert_eq!(Listing::parse(&text).unwrap(), desk);
    }

    #[test]
    fn what_a_factory_can_leave_alone_breaks_nothing() {
        for (from, to) in [
            ("fn oil(&self) {}", "pub fn oil(&self) {}"),
            ("fn oil(&self) {}", "fn grease(&self) {}"),
            ("pub on: bool,", "pub on: bool, pub watts: u8,"),
            ("pub on: bool, bulb: u8", "pub on: bool"),
            ("#[derive(Clone)]", "#[derive(Clone, Debug)]"),
            ("fn new(legs: u8)", "fn new(feet: u8)"),
            ("Option<crate::hidden::Lamp>", "Option<Lamp>"),
            ("fn sit(&self);", "fn sit(&self) {}"),
            ("fn rise(&self) {}", "fn rise(&self) {} fn lean(&self) {}"),
            ("pub struct Unseen { pub legs: u8 }", ""),
            ("LEGS: u8 = 4", "LEGS: u8 = 3"),
            ("pub fn new", "pub const fn new"),
            ("trait Sits: Send + Sync", "trait Sits: Sync + Send"),
            (
                "pub const LEGS",
                "pub struct Chair { pub legs: u8 } pub const LEGS",
            ),
        ] {
            assert_eq!(broken_by(from, to), Vec::<String>::new(), "{from} -> {to}");
        }
    }

    #[test]
    fn what_stops_a_factory_that_compiled_is_named() {
        for (from, to, broken) in [
            (
                "pub legs: u8, pub lamp",
                "pub legs: u8, pub drawers: u8, pub lamp",
                "Desk::drawers",
            ),
            (
                "pub legs: u8, pub lamp",
                "pub legs: u8, drawers: u8, pub lamp",
                "Desk",
            ),
            (
                "pub legs: u8, pub lamp",
                "pub legs: u16, pub lamp",
                "Desk::legs",
            ),
            ("pub legs: u8, pub lamp", "pub lamp", "Desk::legs"),
            (
                "fn new(legs: u8)",
                "fn new(legs: u8, lamp: Lamp)",
                "Desk::new",
            ),
            ("pub fn new", "fn new", "Desk::new"),
            ("#[derive(Clone)]", "", "Clone for Desk"),
            ("Glad,", "Glad, Bored,", "Mood::Bored"),
            ("pub enum Mood", "#[non_exhaustive] pub enum Mood", "Mood"),
            ("why: String", "why: String, since: u8", "Mood::Sad::since"),
            ("fn rise(&self) {}", "fn rise(&self);", "Sits::rise"),
            (
                "fn rise(&self) {}",
                "fn rise(&self) {} fn lean(&self);",
                "Sits::lean",
            ),
            ("Mood, Sits", "Mood", "Sits"),
            ("pub use jiff::Span;", "", "Span"),
            ("door(width: u8)", "door(width: u16)", "open::door"),
            (
                "Sits: Send + Sync",
                "Sits: Send + Sync + std::fmt::Debug",
                "Sits",
            ),
            ("Sits: Send + Sync", "Sits: Send", "Sits"),
            ("type Seat: Clone", "type Seat: Clone + Copy", "Sits::Seat"),
            ("type Seat: Clone", "type Seat", "Sits::Seat"),
            ("pub fn door", "pub async fn door", "open::door"),
            ("pub fn new", "pub async fn new", "Desk::new"),
            ("pub fn new", "pub unsafe fn new", "Desk::new"),
            ("pub fn new", "pub extern \"C\" fn new", "Desk::new"),
            ("fn rise(&self)", "async fn rise(&self)", "Sits::rise"),
            ("const fn close", "fn close", "open::close"),
        ] {
            assert_eq!(broken_by(from, to), [broken], "{from} -> {to}");
        }
    }

    const STOPS: &str = "
        mod till; mod safe; mod stops;
        pub use stops::{Named, Stop, count};
        pub use safe::Error as SafeError;
        pub fn close_till() -> Result<u8, till::Error> { todo!() }
        pub fn both() -> (till::Error, safe::Error) { todo!() }
    ";
    const FAILS: &str = "
        #[derive(Debug, thiserror::Error)]
        pub enum Error { #[error(transparent)] Read(#[from] std::io::Error), #[error(\"shut\")] Shut }
    ";
    const STOPPED: &str = "
        use std::fmt; use crate::{safe, till::Error};
        #[derive(Debug, thiserror::Error)]
        pub enum Stop { #[error(\"till\")] Till(#[from] Error), #[error(\"told\")] Told(String) }
        impl From<safe::Error> for Stop { fn from(_: safe::Error) -> Stop { todo!() } }
        impl From<std::io::Error> for Stop { fn from(_: std::io::Error) -> Stop { todo!() } }
        impl From<fmt::Error> for Stop { fn from(_: fmt::Error) -> Stop { todo!() } }
        impl From<Unheard> for Stop { fn from(_: Unheard) -> Stop { todo!() } }
        struct Unheard;
        #[derive(Clone)] pub struct Named(String);
        impl From<Named> for String { fn from(_: Named) -> String { todo!() } }
        impl<'a> IntoIterator for &'a Named { type Item = &'a Error; type IntoIter = std::vec::IntoIter<&'a Error>; }
        pub fn count(by: fn(which: &Error) -> u8) -> Result<u8, Error> { todo!() }
    ";

    fn stops(edits: &[(&str, &str)]) -> anyhow::Result<Listing> {
        let crates = tempfile::tempdir().unwrap();
        let source = crates.path().join("front/src");
        std::fs::create_dir_all(&source).unwrap();
        let files = [
            ("lib.rs", STOPS),
            ("till.rs", FAILS),
            ("safe.rs", FAILS),
            ("stops.rs", STOPPED),
        ];
        for (from, _) in edits {
            assert!(files.iter().any(|(_, text)| text.contains(from)), "{from}");
        }
        for (file, text) in files {
            let edited = edits.iter().fold(String::from(text), |text, (from, to)| {
                text.replace(from, to)
            });
            std::fs::write(source.join(file), edited).unwrap();
        }
        Listing::of(&Api::of(crates.path(), "front").unwrap())
    }

    fn broken_stops(edits: &[(&str, &str)]) -> Vec<String> {
        stops(edits)
            .unwrap()
            .breaks_since(&stops(&[]).unwrap())
            .into_iter()
            .map(|broken| broken.path)
            .collect()
    }

    #[test]
    fn every_conversion_a_factory_can_use_is_listed_by_the_types_it_joins() {
        let listing = stops(&[]).unwrap();
        let text = listing.text();
        let conversions: Vec<&str> = text
            .lines()
            .filter(|line| line.starts_with("impl From<"))
            .collect();
        assert_eq!(
            conversions,
            [
                "impl From<Named> for String",
                "impl From<SafeError> for Stop",
                "impl From<front::till::Error> for Stop",
                "impl From<std::fmt::Error> for Stop",
                "impl From<std::io::Error> for SafeError",
                "impl From<std::io::Error> for Stop",
                "impl From<std::io::Error> for front::till::Error",
            ]
        );
        assert_eq!(Listing::parse(&text).unwrap(), listing);
    }

    #[test]
    fn a_conversion_that_is_gone_is_named() {
        for (from, to, broken) in [
            (
                "Till(#[from] Error)",
                "Till(Error)",
                "From<front::till::Error> for Stop",
            ),
            (
                "impl From<safe::Error> for Stop { fn from(_: safe::Error) -> Stop { todo!() } }",
                "",
                "From<SafeError> for Stop",
            ),
            (
                "impl From<fmt::Error> for Stop { fn from(_: fmt::Error) -> Stop { todo!() } }",
                "",
                "From<std::fmt::Error> for Stop",
            ),
            (
                "impl From<Named> for String { fn from(_: Named) -> String { todo!() } }",
                "",
                "From<Named> for String",
            ),
            ("#[error(\"told\")] Told(String)", "", "Stop::Told"),
        ] {
            let found = broken_stops(&[(from, to)]);
            assert_eq!(found[0], broken, "{from} -> {to}: {found:?}");
        }
        assert_eq!(
            broken_stops(&[(
                "impl<'a> IntoIterator for &'a Named { type Item = &'a Error; type IntoIter = std::vec::IntoIter<&'a Error>; }",
                ""
            )]),
            [
                "IntoIterator for &'a Named",
                "<&'a Named as IntoIterator>::IntoIter",
                "<&'a Named as IntoIterator>::Item",
            ]
        );
    }

    #[test]
    fn a_switch_between_two_listed_types_of_one_name_is_named() {
        for (from, to, broken) in [
            (
                "pub fn close_till() -> Result<u8, till::Error>",
                "pub fn close_till() -> Result<u8, safe::Error>",
                "close_till",
            ),
            (
                "-> Result<u8, Error>",
                "-> Result<u8, safe::Error>",
                "count",
            ),
            ("-> Result<u8, Error>", "-> Result<u8, fmt::Error>", "count"),
            ("Told(String)", "Told(crate::till::String)", "Stop::Told::0"),
        ] {
            let edits = [(from, to), ("Shut }", "Shut } pub struct String;")];
            assert_eq!(broken_stops(&edits), [broken], "{from} -> {to}");
        }
    }

    #[test]
    fn how_a_type_is_written_where_it_is_declared_or_implemented_breaks_nothing() {
        let allowed: [&[(&str, &str)]; 10] = [
            &[
                (
                    "use crate::{safe, till::Error}",
                    "use crate::{safe, till::Error, till}",
                ),
                ("#[from] Error", "#[from] till::Error"),
            ],
            &[("fmt::Error", "core::fmt::Error")],
            &[("which: &Error", "whose: &Error")],
            &[("Told(String)", "Told(std::string::String)")],
            &[
                ("#[from] Error", "Error"),
                (
                    "struct Unheard;",
                    "struct Unheard; impl From<Error> for Stop {}",
                ),
            ],
            &[
                ("#[derive(Clone)]", ""),
                ("struct Unheard;", "struct Unheard; impl Clone for Named {}"),
            ],
            &[
                (
                    "#[derive(Debug, thiserror::Error)]\n        pub enum Stop",
                    "pub enum Stop",
                ),
                (
                    "struct Unheard;",
                    "struct Unheard; impl fmt::Debug for Stop {} impl std::error::Error for Stop {} impl fmt::Display for Stop {}",
                ),
            ],
            &[(
                "impl From<Unheard> for Stop { fn from(_: Unheard) -> Stop { todo!() } }",
                "",
            )],
            &[(
                "pub fn close_till()",
                "pub use till::Error; pub fn close_till()",
            )],
            &[(
                "pub fn close_till()",
                "pub use till::Error as TillError; pub fn close_till()",
            )],
        ];
        for edits in allowed {
            assert_eq!(broken_stops(edits), Vec::<String>::new(), "{edits:?}");
        }
    }

    #[test]
    fn a_type_that_moves_takes_what_mentions_it_along() {
        let shop = |place: &str| {
            let front = "mod hidden; pub use hidden::Stop; mod back { TYPE } pub fn shut() -> Result<Vec<PLACE::Shut>, Stop> { todo!() }";
            let hidden = "pub struct Stop; impl From<PLACE::Shut> for Stop {} TYPE";
            let shut = "pub struct Shut { pub why: u8, pub next: Option<Box<PLACE::Shut>> }";
            let (back, stays) = if place == "crate::back" {
                (shut, "")
            } else {
                ("", shut)
            };
            listing(
                &front.replace("TYPE", back).replace("PLACE", place),
                &hidden.replace("TYPE", stays).replace("PLACE", place),
            )
        };
        let (before, after) = (shop("crate::hidden"), shop("crate::back"));
        assert!(before.text().contains("From<front::hidden::Shut> for Stop"));
        assert!(after.text().contains("From<front::back::Shut> for Stop"));
        assert_eq!(after.breaks_since(&before), []);
    }

    #[test]
    fn a_new_name_for_an_exported_type_is_one_break_and_not_one_for_each_mention() {
        assert_eq!(
            broken_stops(&[("Error as SafeError", "Error as BoxError")]),
            ["SafeError"]
        );
    }

    const REPORT: &str = "
        mod hidden;
        pub use hidden::State as UnitState;
        pub fn list(only: Option<UnitState>) -> Vec<report::Key> { todo!() }
        pub mod report {
            #[derive(Clone)] pub struct Key { pub unit: u8, pub before: Option<Box<Key>> }
            impl Key { pub fn next(self) -> Key { todo!() } }
            impl PartialEq<Key> for Key {}
            impl std::ops::Add<Key> for Key { type Output = Key; }
            impl From<Key> for String { fn from(_: Key) -> String { todo!() } }
            pub struct Sources { pub providers: std::collections::HashMap<Key, String> }
            pub trait Finds { fn find(&self, key: &Key) -> bool; }
            pub fn key_of() -> Option<Key> { todo!() }
        }
    ";
    const STATE: &str = "
        pub enum State { Queued, After(Box<State>) }
        pub struct Other;
        impl From<crate::report::Key> for State { fn from(_: crate::report::Key) -> State { todo!() } }
    ";
    const FURTHER_NAMES: [&str; 5] = [
        "pub use report::Key;",
        "pub use report::Key as ReportKey;",
        "pub use hidden::State;",
        "pub mod states { pub use crate::hidden::State; }",
        "pub use report::Key; pub use hidden::State;",
    ];

    #[test]
    fn a_further_name_for_an_exported_type_breaks_nothing() {
        for further in FURTHER_NAMES {
            let to = format!("mod hidden; {further}");
            let found = broken_in(REPORT, STATE, "mod hidden;", &to);
            assert_eq!(found, Vec::<String>::new(), "{further}");
        }
    }

    #[test]
    fn a_further_name_is_listed_with_the_name_that_mentions_are_written_with() {
        let both = format!("{REPORT} pub use report::Key; pub use hidden::State;");
        let listing = listing(&both, STATE);
        let text = listing.text();
        let same: Vec<&str> = text
            .lines()
            .filter(|line| line.starts_with("same "))
            .collect();
        assert_eq!(same, ["same UnitState as State", "same report::Key as Key"]);
        assert!(
            text.contains("fn list(Option<State>) -> Vec<Key>\n"),
            "{text}"
        );
        assert_eq!(Listing::parse(&text).unwrap(), listing);
    }

    #[test]
    fn one_of_two_names_that_is_gone_is_one_break_and_not_one_for_each_mention() {
        let both = format!("{REPORT} pub use report::Key; pub use hidden::State;");
        for (from, to, broken) in [
            ("pub use report::Key;", "", "Key"),
            ("pub use hidden::State;", "", "State"),
            (
                "pub use hidden::State as UnitState;",
                "use hidden::State as UnitState;",
                "UnitState",
            ),
        ] {
            assert_eq!(broken_in(&both, STATE, from, to), [broken], "{from}");
        }
    }

    #[test]
    fn a_mention_that_switches_to_another_type_is_named_though_its_type_gains_a_name() {
        for further in FURTHER_NAMES {
            let further = format!("mod hidden; pub use hidden::Other; {further}");
            for (from, to, broken) in [
                ("-> Vec<report::Key>", "-> Vec<UnitState>", "list"),
                ("Option<UnitState>", "Option<hidden::Other>", "list"),
                (
                    "HashMap<Key,",
                    "HashMap<crate::Other,",
                    "report::Sources::providers",
                ),
            ] {
                let after = REPORT.replace("mod hidden;", &further).replace(from, to);
                let breaks = listing(&after, STATE).breaks_since(&listing(REPORT, STATE));
                let found: Vec<String> = breaks.into_iter().map(|broken| broken.path).collect();
                assert_eq!(found, [broken], "{further} {from} -> {to}");
            }
        }
    }

    #[test]
    fn two_implementations_that_would_share_one_line_are_refused() {
        let twice = [(
            "struct Unheard;",
            "struct Unheard; pub struct Of<T>(T); impl Clone for Of<u8> {} impl Clone for Of<u16> {} impl Stop { pub fn of(&self) -> Of<u8> { todo!() } }",
        )];
        let said = stops(&twice).unwrap_err().to_string();
        assert!(
            said.contains("impl Clone for front::stops::Of would be listed twice"),
            "{said}"
        );
    }

    const HANDS: &str = "
        pub struct Hand<'a, S = u8> { held: &'a S }
        impl<S> Hand<'_, S> { pub fn say(&self) {} pub const fn both() {} }
        impl Hand<'_> { pub fn keep(&self) {} pub const MOST: u8 = 1; }
        impl<S> Hand<'_, S> where S: Clone { pub fn copy(&self) {} }
    ";

    #[test]
    fn a_method_is_listed_with_the_line_that_opens_its_block() {
        let hands = listing(HANDS, "");
        let text = hands.text();
        let members: Vec<&str> = text
            .lines()
            .filter(|line| line.contains(" Hand::"))
            .collect();
        assert_eq!(
            members,
            [
                "const Hand::MOST: u8, in impl Hand<'_>",
                "fn Hand::both(), in impl<S> Hand<'_, S>, const",
                "fn Hand::copy(&self), in impl<S> Hand<'_, S> where S: Clone",
                "fn Hand::keep(&self), in impl Hand<'_>",
                "fn Hand::say(&self), in impl<S> Hand<'_, S>",
            ]
        );
        assert_eq!(Listing::parse(&text).unwrap(), hands);
    }

    #[test]
    fn a_method_moved_to_another_block_or_given_a_bound_by_its_block_is_named() {
        let moved = HANDS
            .replace("pub fn say(&self) {}", "")
            .replace("pub fn keep", "pub fn say(&self) {} pub fn keep");
        let named = |after: &str| -> Vec<String> {
            let breaks = listing(after, "").breaks_since(&listing(HANDS, ""));
            breaks.into_iter().map(|broken| broken.path).collect()
        };
        assert_eq!(named(&moved), ["Hand::say"]);
        assert_eq!(
            named(&HANDS.replace("impl<S> Hand<'_, S> {", "impl<S: Copy> Hand<'_, S> {")),
            ["Hand::both", "Hand::say"]
        );
        assert_eq!(
            named(&HANDS.replace("where S: Clone", "where S: Clone + Copy")),
            ["Hand::copy"]
        );
        assert_eq!(
            named(&HANDS.replace("pub fn keep", "pub fn drop(&self) {} pub fn keep")),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_note_covers_a_break_when_it_names_the_item_and_its_owner() {
        let broken = |path: &str| Break {
            path: path.to_owned(),
            what: String::new(),
        };
        let note = "`PullRequest` has a new field, `draft`. Clone for Ask is gone, and so is Err of its FromStr.";
        for named in [
            "PullRequest::draft",
            "PullRequest",
            "Clone for Ask",
            "Ask::0",
            "lane::pull_request::PullRequest::draft",
            "Clone for lane::Ask",
            "<Ask as FromStr>::Err",
        ] {
            assert!(broken(named).is_named_in(note), "{named}");
        }
        for unnamed in ["PullRequest::drafts", "Issue::draft", "Debug for Ask"] {
            assert!(!broken(unnamed).is_named_in(note), "{unnamed}");
        }
    }

    #[test]
    fn a_type_handed_out_that_the_reader_cannot_see_is_refused_instead_of_left_out() {
        let crates = tempfile::tempdir().unwrap();
        for (file, text) in [
            (
                "front",
                "mod made { ids!(Id); } use made::Id; pub fn next() -> Id { todo!() }",
            ),
            ("through", "pub fn next() -> back_room::Id { todo!() }"),
            ("back-room", "pub struct Id { pub number: u8 }"),
        ] {
            let source = crates.path().join(file).join("src");
            std::fs::create_dir_all(&source).unwrap();
            std::fs::write(source.join("lib.rs"), text).unwrap();
        }
        let of = |exporter: &str| Listing::of(&Api::of(crates.path(), exporter).unwrap());
        let said = of("front").unwrap_err().to_string();
        assert!(said.contains("mentions Id"), "{said}");
        let through = of("through").unwrap().text();
        assert!(
            through.contains("field back_room::Id::number: u8"),
            "a crate named only by its path is read too: {through}"
        );
    }

    #[test]
    fn an_export_the_reader_cannot_see_is_refused_instead_of_left_out() {
        let crates = tempfile::tempdir().unwrap();
        let source = crates.path().join("front/src");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(
            source.join("lib.rs"),
            "mod made { ids!(Id); } pub use made::Id;",
        )
        .unwrap();
        let api = Api::of(crates.path(), "front").unwrap();
        let said = Listing::of(&api).unwrap_err().to_string();
        assert!(said.contains("pub use made::Id"), "{said}");
    }
}
