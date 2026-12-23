use std::collections::{BTreeMap, BTreeSet};

use anyhow::bail;
use syn::visit::Visit;
use syn::{Attribute, Fields, Generics, ImplItem, Item, ItemImpl, Signature, TraitItem, Type};

use crate::api::{Api, Found, Place, declared, implementor, is_public, names_of, only_in_tests};
use crate::mentions::Mentions;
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
# open: a factory can write the struct or variant out field by field, or match every variant of the enum.
# const: a factory can call it in a constant.
# required: a factory's own implementation of the trait has to have it.
# unnamed: wf does not export it but hands it out, so a factory can use its members. It is listed by where it is declared.
";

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
            exported: Vec::new(),
            handed_out: BTreeMap::new(),
            listing: Listing::default(),
        };
        reading.module(&Place::root(&api.exporter), "", &mut Vec::new())?;
        reading.exported_items()?;
        reading.handed_out_items()?;
        Ok(reading.listing)
    }

    pub fn text(&self) -> String {
        let mut text = String::from(HEADER);
        for (name, shape) in &self.items {
            text.push_str(&format!("{} {}{}", name.kind, name.path, shape.text));
            for mark in &shape.marks {
                text.push_str(mark.text());
            }
            text.push('\n');
        }
        text
    }

    pub fn parse(text: &str) -> anyhow::Result<Listing> {
        let mut listing = Listing::default();
        for line in text.lines().filter(|line| !line.starts_with('#')) {
            let Some((kind, mut item)) = line.split_once(' ') else {
                bail!("{line:?} lists no item");
            };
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

    pub fn breaks_since(&self, before: &Listing) -> Vec<Break> {
        let before = &before.with_moves_to(self);
        let mut breaks = Vec::new();
        for (name, was) in &before.items {
            let what = match self.items.get(name) {
                None if self.lost_the_owner_of(name) => continue,
                None if was.is(Mark::Unnamed) && !self.mentions(name.last()) => continue,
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
        let mut moved = self.clone();
        let is_new = |name: &&Name| name.is_a_type() && !self.has_a_type_at(&name.path);
        for (name, shape) in &self.items {
            if !name.is_a_type() || !shape.is(Mark::Unnamed) || after.has_a_type_at(&name.path) {
                continue;
            }
            let was = &name.path;
            let new_place = after
                .items
                .keys()
                .filter(is_new)
                .filter(|new| new.last() == name.last() && !moved.has_a_type_at(&new.path))
                .min_by_key(|new| moved.moved(was, &new.path).differences_from(after));
            if let Some(new_place) = new_place {
                moved = moved.moved(was, &new_place.path);
            }
        }
        moved
    }

    fn moved(&self, was: &str, is: &str) -> Listing {
        let items = self.items.iter();
        Listing {
            items: items
                .map(|(name, shape)| (name.moved(was, is), shape.clone()))
                .collect(),
        }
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

    fn mentions(&self, called: &str) -> bool {
        self.items.values().any(|shape| {
            shape
                .text
                .split(|c: char| !is_in_a_name(c))
                .any(|word| word == called)
        })
    }

    fn lost_the_owner_of(&self, name: &Name) -> bool {
        name.owner_path().is_some() && self.owner_of(name).is_none()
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

    fn moved(&self, was: &str, is: &str) -> Name {
        let path = if self.kind == IMPLEMENTATION {
            self.path
                .strip_suffix(was)
                .filter(|before| before.ends_with(" for "))
                .map(|before| format!("{before}{is}"))
        } else {
            let (opened, path) = match self.path.strip_prefix('<') {
                Some(path) => ("<", path),
                None => ("", self.path.as_str()),
            };
            path.strip_prefix(was)
                .filter(|after| {
                    after.is_empty() || after.starts_with("::") || after.starts_with(" as ")
                })
                .map(|after| format!("{opened}{is}{after}"))
        };
        Name {
            kind: self.kind.clone(),
            path: path.unwrap_or_else(|| self.path.clone()),
        }
    }

    fn owner_path(&self) -> Option<&str> {
        if self.kind == IMPLEMENTATION {
            return self.path.split_once(" for ").map(|(_, owner)| owner);
        }
        if let Some(implementor) = self.path.strip_prefix('<') {
            return implementor.split_once(" as ").map(|(owner, _)| owner);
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

#[derive(Clone)]
struct Implementation<'a> {
    from: Place,
    block: &'a ItemImpl,
}

type Implementations<'a> = BTreeMap<Place, Vec<Implementation<'a>>>;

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
                    found.entry(place).or_default().push(Implementation {
                        from: from.clone(),
                        block,
                    });
                }
            }
        }
    }
    found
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
    exported: Vec<(Place, String)>,
    handed_out: BTreeMap<Place, Reach>,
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
                (Some(Found::Outside), true) => {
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
        while let Some((place, reach)) = self
            .handed_out
            .iter()
            .filter(|(place, _)| !listed.contains(place))
            .min_by_key(|(_, reach)| **reach)
            .map(|(place, reach)| (place.clone(), *reach))
        {
            self.item(&place, &place.full(), reach)?;
            listed.insert(place);
        }
        Ok(())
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
                self.constant(listed, called, &item.generics, &item.ty)?;
            }
            Item::Static(item) => {
                let shape = marked(format!(": {}", shape::ty(&item.ty)));
                self.listing.add("static", called, shape)?;
                self.follow(&from, &Generics::default(), |mentions| {
                    mentions.visit_type(&item.ty);
                })?;
            }
            Item::Fn(item) => {
                self.function(listed, called, &Generics::default(), &item.sig, false)?;
            }
            Item::Type(item) => {
                let (parameters, _) = shape::generics(&item.generics);
                let shape = marked(format!("{parameters} = {}", shape::ty(&item.ty)));
                self.listing.add("type", called, shape)?;
                self.follow_alias(listed, &item.generics, &item.ty)?;
            }
            Item::Struct(item) => {
                let open = listed.can_be_written()
                    && !is_non_exhaustive(&item.attrs)
                    && item.fields.iter().all(|field| is_public(&field.vis));
                let shape = marked(shape::declaration(&item.generics, None));
                self.listing
                    .add("struct", called, shape.marked(Mark::Open, open))?;
                self.fields(listed, called, &item.generics, &item.fields, false)?;
                self.derives(called, &item.attrs)?;
            }
            Item::Enum(item) => {
                let open = listed.can_be_written() && !is_non_exhaustive(&item.attrs);
                let shape = marked(shape::declaration(&item.generics, None));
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
                self.derives(called, &item.attrs)?;
            }
            Item::Trait(item) => {
                let shape = marked(shape::declaration(&item.generics, Some(&item.supertraits)));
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
    ) -> anyhow::Result<()> {
        let shape = Shape::of(format!(": {}", shape::constant(ty)));
        self.listing.add("const", path, shape)?;
        self.follow(listed.from, generics, |mentions| mentions.visit_type(ty))
    }

    fn function(
        &mut self,
        listed: Listed<'_>,
        path: &str,
        generics: &Generics,
        signature: &Signature,
        required: bool,
    ) -> anyhow::Result<()> {
        let shape = Shape::of(shape::signature(signature))
            .marked(Mark::Const, signature.constness.is_some())
            .marked(Mark::Required, required);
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
            if all_public || is_public(&field.vis) {
                let name = field
                    .ident
                    .as_ref()
                    .map_or_else(|| at.to_string(), ToString::to_string);
                let shape = Shape::of(format!(": {}", shape::ty(&field.ty)));
                self.listing
                    .add("field", &format!("{owner}::{name}"), shape)?;
                self.follow(listed.from, generics, |mentions| {
                    mentions.visit_type(&field.ty);
                })?;
            }
        }
        Ok(())
    }

    fn derives(&mut self, called: &str, attributes: &[Attribute]) -> anyhow::Result<()> {
        let mut names = Vec::new();
        for attribute in attributes {
            if attribute.path().is_ident("derive") {
                attribute.parse_nested_meta(|derived| {
                    names.extend(names_of(&derived.path).pop());
                    Ok(())
                })?;
            }
        }
        for name in names {
            self.implements(&name, called)?;
        }
        Ok(())
    }

    fn implements(&mut self, name: &str, called: &str) -> anyhow::Result<()> {
        let path = format!("{name} for {called}");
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
            match member {
                TraitItem::Fn(member)
                    if listed.can_be_written() || member.sig.receiver().is_some() =>
                {
                    let path = listed.within(&member.sig.ident);
                    let required = required(member.default.is_some());
                    self.function(listed, &path, generics, &member.sig, required)?;
                }
                TraitItem::Const(member) if listed.can_be_written() => {
                    let shape = Shape::of(format!(": {}", shape::constant(&member.ty)))
                        .marked(Mark::Required, required(member.default.is_some()));
                    self.listing
                        .add("const", &listed.within(&member.ident), shape)?;
                    self.follow(listed.from, generics, |mentions| {
                        mentions.visit_type(&member.ty);
                    })?;
                }
                TraitItem::Type(member) => {
                    let text = shape::declaration(&member.generics, Some(&member.bounds));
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
        for Implementation { from, block } in
            self.implementations.get(place).cloned().unwrap_or_default()
        {
            let listed = Listed {
                from: &from,
                ..listed
            };
            if let Some((implemented, _)) = &block.trait_ {
                self.implements_with_types(&shape::path(implemented), listed, block)?;
                continue;
            }
            for member in &block.items {
                match member {
                    ImplItem::Fn(member)
                        if is_public(&member.vis)
                            && !only_in_tests(&member.attrs)
                            && (listed.can_be_written() || member.sig.receiver().is_some()) =>
                    {
                        let path = listed.within(&member.sig.ident);
                        self.function(listed, &path, &block.generics, &member.sig, false)?;
                    }
                    ImplItem::Const(member)
                        if is_public(&member.vis)
                            && !only_in_tests(&member.attrs)
                            && listed.can_be_written() =>
                    {
                        let path = listed.within(&member.ident);
                        self.constant(listed, &path, &block.generics, &member.ty)?;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn implements_with_types(
        &mut self,
        implemented: &str,
        listed: Listed<'_>,
        block: &ItemImpl,
    ) -> anyhow::Result<()> {
        self.implements(implemented, listed.called)?;
        for member in &block.items {
            if let ImplItem::Type(member) = member {
                let path = format!("<{} as {implemented}>::{}", listed.called, member.ident);
                let shape = Shape::of(format!(" = {}", shape::ty(&member.ty)));
                self.listing.add("type", &path, shape)?;
                self.follow(listed.from, &block.generics, |mentions| {
                    mentions.visit_type(&member.ty);
                })?;
            }
        }
        Ok(())
    }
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
            .filter(|line| !line.starts_with('#') && line.contains("front::"))
            .collect();
        assert_eq!(
            handed_out,
            [
                "enum front::hidden::Shut, unnamed",
                "field front::hidden::Drawer::coins: u8",
                "field front::hidden::Keys::0: u8",
                "field front::hidden::Maker::name: String",
                "field front::hidden::Shut::Night::until: u8",
                "field front::hidden::Stock::from: Maker",
                "field front::hidden::Stock::lamps: u8",
                "field front::hidden::Unread::line: u8",
                "fn front::hidden::Sorts::before(&self) -> bool",
                "fn front::hidden::Stock::count(&self) -> u8",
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
        assert!(text.contains("type <Shop as FromStr>::Err = Unread"));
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
                "<Shop as FromStr>::Err",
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
    fn a_type_no_longer_handed_out_is_named_only_when_its_name_now_means_another() {
        let stock = "pub fn stock(&self) -> &crate::hidden::Stock { todo!() }";
        assert_eq!(broken_in(SHOP, BEHIND, stock, ""), ["Shop::stock"]);
        assert_eq!(
            broken_in(SHOP, BEHIND, "&crate::hidden::Stock", "&jiff::Stock"),
            ["front::hidden::Stock"]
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
                "fn Desk::new(u8) -> Desk",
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
