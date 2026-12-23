use std::collections::BTreeMap;

use anyhow::bail;
use syn::{Attribute, Fields, Generics, ImplItem, Item, ItemImpl, TraitItem};

use crate::api::{Api, Found, Place, declared, implementor, is_public, names_of, only_in_tests};
use crate::shape;

const OPEN: &str = ", open";
const REQUIRED: &str = ", required";

const HEADER: &str = "\
# What a factory built on wf can name. cargo xtask api writes this file.
# open: a factory can write the struct or variant out field by field, or match every variant of the enum.
# required: a factory's own implementation of the trait has to have it.
";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Name {
    kind: String,
    path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Shape {
    text: String,
    open: bool,
    required: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    items: BTreeMap<Name, Shape>,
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
            .split(|c: char| !is_in_a_name(c))
            .filter(|name| !name.is_empty() && !name.bytes().all(|byte| byte.is_ascii_digit()))
            .all(|name| words.contains(&name))
    }
}

fn is_in_a_name(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Listing {
    pub fn of(api: &Api) -> anyhow::Result<Listing> {
        let mut reading = Reading {
            api,
            implementations: implementations(api),
            listing: Listing::default(),
        };
        reading.module(&Place::root(&api.exporter), "", &mut Vec::new())?;
        Ok(reading.listing)
    }

    pub fn text(&self) -> String {
        let mut text = String::from(HEADER);
        for (name, shape) in &self.items {
            text.push_str(&format!("{} {}{}", name.kind, name.path, shape.text));
            for (holds, mark) in [(shape.open, OPEN), (shape.required, REQUIRED)] {
                text.push_str(if holds { mark } else { "" });
            }
            text.push('\n');
        }
        text
    }

    pub fn parse(text: &str) -> anyhow::Result<Listing> {
        let mut listing = Listing::default();
        for line in text.lines().filter(|line| !line.starts_with('#')) {
            let Some((kind, item)) = line.split_once(' ') else {
                bail!("{line:?} lists no item");
            };
            let (item, required) = without(item, REQUIRED);
            let (item, open) = without(item, OPEN);
            let end = if kind == IMPLEMENTATION {
                item.len()
            } else {
                item.find(|c: char| !(is_in_a_name(c) || c == ':'))
                    .unwrap_or(item.len())
            };
            let path = item[..end].trim_end_matches(':');
            listing.add(kind, path, item[path.len()..].to_owned(), open, required);
        }
        Ok(listing)
    }

    pub fn breaks_since(&self, before: &Listing) -> Vec<Break> {
        let mut breaks = Vec::new();
        for (name, was) in &before.items {
            let what = match self.items.get(name) {
                None if self.lost_its_owner(name) => continue,
                None => String::from("is gone"),
                Some(is) if is.text != was.text => format!(
                    "was `{}{}` and is `{}{}`",
                    name.path, was.text, name.path, is.text
                ),
                Some(is) if was.open && !is.open => String::from(match name.kind.as_str() {
                    "enum" => "can no longer be matched without a wildcard",
                    _ => "can no longer be written out field by field",
                }),
                Some(is) if is.required && !was.required => {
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
            let owner_was_open = before.owner_of(name).is_some_and(|owner| owner.open);
            let what = match name.kind.as_str() {
                "field" if owner_was_open => {
                    "is a new field, and a factory that writes its owner out has to set it"
                }
                "variant" if owner_was_open => {
                    "is a new variant, and a factory that matches every variant has to handle it"
                }
                _ if is.required && before.owner_of(name).is_some() => {
                    "is new without a default, and a factory's own implementation has to have it"
                }
                _ => continue,
            };
            breaks.push(name.breaks(String::from(what)));
        }
        breaks
    }

    fn lost_its_owner(&self, name: &Name) -> bool {
        name.owner_path()
            .is_some_and(|_| self.owner_of(name).is_none())
    }

    fn owner_of(&self, name: &Name) -> Option<&Shape> {
        let owner = name.owner_path()?;
        ["struct", "enum", "variant", "trait", "type"]
            .iter()
            .find_map(|kind| {
                self.items.get(&Name {
                    kind: String::from(*kind),
                    path: owner.to_owned(),
                })
            })
    }

    fn add(&mut self, kind: &str, path: &str, text: String, open: bool, required: bool) {
        self.items.insert(
            Name {
                kind: kind.to_owned(),
                path: path.to_owned(),
            },
            Shape {
                text,
                open,
                required,
            },
        );
    }
}

const IMPLEMENTATION: &str = "impl";

impl Name {
    fn owner_path(&self) -> Option<&str> {
        if self.kind == IMPLEMENTATION {
            return self.path.split_once(" for ").map(|(_, owner)| owner);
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

fn without<'a>(item: &'a str, mark: &str) -> (&'a str, bool) {
    item.strip_suffix(mark)
        .map_or((item, false), |item| (item, true))
}

type Implementations<'a> = BTreeMap<Place, Vec<&'a ItemImpl>>;

fn implementations(api: &Api) -> Implementations<'_> {
    let mut found = Implementations::new();
    for (krate, modules) in &api.read {
        for (path, module) in modules {
            let from = Place {
                krate: krate.clone(),
                path: path.clone(),
            };
            for item in &module.items {
                if let Item::Impl(block) = item
                    && let Some(path) = implementor(block)
                    && let Some(Found::Item(place)) = api.at_path(&from, &path, &mut Vec::new())
                {
                    found.entry(place).or_default().push(block);
                }
            }
        }
    }
    found
}

struct Reading<'a> {
    api: &'a Api,
    implementations: Implementations<'a>,
    listing: Listing,
}

impl Reading<'_> {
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
                    _ => self.item(&place, &called)?,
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
                (Some(Found::Item(place)), true) => self.item(&place, &called)?,
                (Some(Found::Module(place)), true) => {
                    self.module(&place, &format!("{called}::"), within)?;
                }
                (Some(Found::Module(place)), false) => self.module(&place, prefix, within)?,
                (Some(Found::Outside), true) => {
                    self.listing
                        .add("use", &called, format!(" from {path}"), false, false);
                }
                _ => bail!(
                    "cannot list what `pub use {path}` makes public: export an item its crate declares outside a macro, by its name"
                ),
            }
        }
        within.pop();
        Ok(())
    }

    fn item(&mut self, place: &Place, called: &str) -> anyhow::Result<()> {
        let api = self.api;
        let declares = place.path.split_last().and_then(|(name, module)| {
            api.read
                .get(&place.krate)?
                .get(module)?
                .items
                .iter()
                .find(|item| declared(item).is_some_and(|(declared, _)| declared == *name))
        });
        let Some(item) = declares else {
            bail!("{called} is public, and its declaration was not found");
        };
        let mut add = |kind: &str, text: String, open: bool| {
            self.listing.add(kind, called, text, open, false);
        };
        match item {
            Item::Const(item) => add("const", format!(": {}", shape::constant(&item.ty)), false),
            Item::Static(item) => add("static", format!(": {}", shape::ty(&item.ty)), false),
            Item::Fn(item) => add("fn", shape::signature(&item.sig), false),
            Item::Type(item) => {
                let (parameters, _) = shape::generics(&item.generics);
                let text = format!("{parameters} = {}", shape::ty(&item.ty));
                add("type", text, false);
            }
            Item::Struct(item) => {
                let open = !is_non_exhaustive(&item.attrs)
                    && item.fields.iter().all(|field| is_public(&field.vis));
                add("struct", generic(&item.generics), open);
                self.fields(called, &item.fields, false);
                self.derives(called, &item.attrs)?;
            }
            Item::Enum(item) => {
                let open = !is_non_exhaustive(&item.attrs);
                add("enum", generic(&item.generics), open);
                for variant in &item.variants {
                    let path = format!("{called}::{}", variant.ident);
                    let kind_of_fields = match variant.fields {
                        Fields::Named(_) => " {}",
                        Fields::Unnamed(_) => "()",
                        Fields::Unit => "",
                    };
                    self.listing.add(
                        "variant",
                        &path,
                        String::from(kind_of_fields),
                        !is_non_exhaustive(&variant.attrs),
                        false,
                    );
                    self.fields(&path, &variant.fields, true);
                }
                self.derives(called, &item.attrs)?;
            }
            Item::Trait(item) => {
                add("trait", generic(&item.generics), false);
                self.trait_members(called, &item.items);
            }
            _ => bail!("{called} is public, and of a kind the listing does not know"),
        }
        self.implementations_of(place, called);
        Ok(())
    }

    fn fields(&mut self, owner: &str, fields: &Fields, all_public: bool) {
        for (at, field) in fields.iter().enumerate() {
            if all_public || is_public(&field.vis) {
                let name = field
                    .ident
                    .as_ref()
                    .map_or_else(|| at.to_string(), ToString::to_string);
                let text = format!(": {}", shape::ty(&field.ty));
                self.listing
                    .add("field", &format!("{owner}::{name}"), text, false, false);
            }
        }
    }

    fn derives(&mut self, called: &str, attributes: &[Attribute]) -> anyhow::Result<()> {
        for attribute in attributes {
            if attribute.path().is_ident("derive") {
                attribute.parse_nested_meta(|derived| {
                    if let Some(name) = names_of(&derived.path).last() {
                        self.implements(name, called);
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    fn implements(&mut self, name: &str, called: &str) {
        let path = format!("{name} for {called}");
        self.listing
            .add(IMPLEMENTATION, &path, String::new(), false, false);
    }

    fn trait_members(&mut self, owner: &str, members: &[TraitItem]) {
        for member in members {
            let (kind, name, text, has_default) = match member {
                TraitItem::Fn(member) => (
                    "fn",
                    &member.sig.ident,
                    shape::signature(&member.sig),
                    member.default.is_some(),
                ),
                TraitItem::Const(member) => (
                    "const",
                    &member.ident,
                    format!(": {}", shape::constant(&member.ty)),
                    member.default.is_some(),
                ),
                TraitItem::Type(member) => (
                    "type",
                    &member.ident,
                    generic(&member.generics),
                    member.default.is_some(),
                ),
                _ => continue,
            };
            let path = format!("{owner}::{name}");
            self.listing.add(kind, &path, text, false, !has_default);
        }
    }

    fn implementations_of(&mut self, place: &Place, called: &str) {
        let Some(blocks) = self.implementations.get(place).cloned() else {
            return;
        };
        for block in blocks {
            if let Some((implemented, _)) = &block.trait_ {
                self.implements(&shape::path(implemented), called);
                continue;
            }
            for member in &block.items {
                match member {
                    ImplItem::Fn(member)
                        if is_public(&member.vis) && !only_in_tests(&member.attrs) =>
                    {
                        let path = format!("{called}::{}", member.sig.ident);
                        let text = shape::signature(&member.sig);
                        self.listing.add("fn", &path, text, false, false);
                    }
                    ImplItem::Const(member)
                        if is_public(&member.vis) && !only_in_tests(&member.attrs) =>
                    {
                        let path = format!("{called}::{}", member.ident);
                        let text = format!(": {}", shape::constant(&member.ty));
                        self.listing.add("const", &path, text, false, false);
                    }
                    _ => {}
                }
            }
        }
    }
}

fn generic(generics: &Generics) -> String {
    let (parameters, bounds) = shape::generics(generics);
    format!("{parameters}{bounds}")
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
        pub mod open { pub fn door(width: u8) {} pub struct Hall; }
        pub use hidden::{Desk, Lamp, Mood, Sits};
        pub use jiff::Span;
        pub const LEGS: u8 = 4;
    ";
    const HIDDEN: &str = "
        #[derive(Clone)] pub struct Desk { pub legs: u8, pub lamp: Option<crate::hidden::Lamp> }
        impl Desk { pub fn new(legs: u8) -> Desk { todo!() } fn oil(&self) {} }
        pub struct Lamp { pub on: bool, bulb: u8 }
        pub enum Mood { Glad, Sad { why: String } }
        pub trait Sits { fn sit(&self); fn rise(&self) {} }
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

    fn broken_by(from: &str, to: &str) -> Vec<String> {
        assert!(DESK.contains(from) || HIDDEN.contains(from), "{from}");
        let after = listing(&DESK.replace(from, to), &HIDDEN.replace(from, to));
        after
            .breaks_since(&listing(DESK, HIDDEN))
            .into_iter()
            .map(|broken| broken.path)
            .collect()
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
                "fn Desk::new(u8) -> Desk",
                "fn Sits::rise(&self)",
                "fn Sits::sit(&self), required",
                "fn open::door(u8)",
                "impl Clone for Desk",
                "struct Desk, open",
                "struct Lamp",
                "struct open::Hall, open",
                "trait Sits",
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
        ] {
            assert_eq!(broken_by(from, to), [broken], "{from} -> {to}");
        }
    }

    #[test]
    fn a_note_covers_a_break_when_it_names_the_item_and_its_owner() {
        let broken = |path: &str| Break {
            path: path.to_owned(),
            what: String::new(),
        };
        let note = "`PullRequest` has a new field, `draft`. Clone for Ask is gone.";
        for named in [
            "PullRequest::draft",
            "PullRequest",
            "Clone for Ask",
            "Ask::0",
        ] {
            assert!(broken(named).is_named_in(note), "{named}");
        }
        for unnamed in ["PullRequest::drafts", "Issue::draft", "Debug for Ask"] {
            assert!(!broken(unnamed).is_named_in(note), "{unnamed}");
        }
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
