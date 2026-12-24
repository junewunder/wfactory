use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use syn::visit::{self, Visit};
use syn::{Fields, ImplItem, Item, TraitItem, Type, UseTree, Visibility};

pub(crate) type Segments = Vec<String>;

pub struct Api {
    pub(crate) exporter: String,
    pub(crate) read: BTreeMap<String, Modules>,
}

pub(crate) type Modules = BTreeMap<Segments, Module>;

#[derive(Default)]
pub(crate) struct Module {
    pub items: Vec<Item>,
    pub uses: Vec<Use>,
}

#[derive(Clone)]
pub(crate) struct Use {
    pub public: bool,
    pub path: Segments,
    pub called: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Place {
    pub krate: String,
    pub path: Segments,
}

impl Place {
    pub fn root(krate: &str) -> Place {
        Place {
            krate: krate.to_owned(),
            path: Vec::new(),
        }
    }

    pub fn within(&self, name: &str) -> Place {
        let mut inner = self.clone();
        inner.path.push(name.to_owned());
        inner
    }

    pub fn full(&self) -> String {
        format!("{}::{}", self.krate, self.path.join("::"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Found {
    Module(Place),
    Item(Place),
    Outside(Segments),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sees {
    Public,
    All,
}

impl Api {
    pub fn of(crates: &Path, exporter: &str) -> anyhow::Result<Api> {
        let mut read = BTreeMap::new();
        let mut to_read = vec![exporter.to_owned()];
        while let Some(krate) = to_read.pop() {
            if read.contains_key(&krate) {
                continue;
            }
            let Some(source) = source_of(crates, &krate) else {
                bail!("{} has no crate {krate}", crates.display());
            };
            let mut modules = Modules::new();
            read_module(
                parsed(&source.join("lib.rs"))?,
                &source,
                Vec::new(),
                &mut modules,
            )?;
            let mut named = FirstNames::default();
            for module in modules.values() {
                let used = module.uses.iter().filter_map(|used| used.path.first());
                named.0.extend(used.cloned());
                for item in &module.items {
                    named.visit_item(item);
                }
            }
            let is_a_crate = |name: &String| source_of(crates, name).is_some();
            to_read.extend(named.0.into_iter().filter(is_a_crate));
            read.insert(krate, modules);
        }
        Ok(Api {
            exporter: exporter.to_owned(),
            read,
        })
    }

    pub fn fault(&self, phrase: &str) -> Option<String> {
        let names = self.names_in(phrase)?;
        let exporter = self.exporter.clone();
        let mut found = Found::Module(Place::root(&exporter));
        for (at, name) in names.iter().enumerate() {
            let owner = names[..at].join("::");
            found = match found {
                Found::Module(module) => {
                    match self.named(&module, name, Sees::Public, &mut Vec::new()) {
                        Some(found) => found,
                        None if at == 0 => return Some(format!("{exporter} exports no {name}")),
                        None => return Some(format!("{exporter}::{owner} exports no {name}")),
                    }
                }
                Found::Item(item) if at + 1 == names.len() && self.has_member(&item, name) => {
                    return None;
                }
                Found::Item(_) => {
                    return Some(format!(
                        "{owner} has no public function, field or variant {}",
                        names[at..].join("::")
                    ));
                }
                Found::Outside(_) => {
                    return Some(format!(
                        "{owner} is from outside this workspace, where this check cannot look for {name}"
                    ));
                }
            };
        }
        None
    }

    fn names_in(&self, phrase: &str) -> Option<Segments> {
        let end = |text: &str, also: &str| {
            text.find(|c: char| !(c.is_alphanumeric() || c == '_' || also.contains(c)))
                .unwrap_or(text.len())
        };
        if let Some(member) = phrase.strip_prefix("cx.") {
            let member = &member[..end(member, "")];
            return Some(vec![String::from("Cx"), member.to_owned()]);
        }
        let path = &phrase[..end(phrase, ":")];
        let names: Segments = path.split("::").map(str::to_owned).collect();
        let (first, rest) = names.split_first()?;
        if rest.is_empty() {
            None
        } else if *first == self.exporter {
            Some(rest.to_vec())
        } else {
            first.starts_with(char::is_uppercase).then_some(names)
        }
    }

    fn named(
        &self,
        at: &Place,
        name: &str,
        sees: Sees,
        asked: &mut Vec<(Place, String)>,
    ) -> Option<Found> {
        let asking = (at.clone(), name.to_owned());
        if asked.contains(&asking) {
            return None;
        }
        asked.push(asking);
        let module = self.read.get(&at.krate)?.get(&at.path)?;
        let visible = |public: bool| public || sees == Sees::All;
        for item in &module.items {
            if let Some((called, visibility)) = declared(item)
                && called == name
                && visible(is_public(visibility))
            {
                let place = at.within(name);
                return Some(match item {
                    Item::Mod(_) => Found::Module(place),
                    _ => Found::Item(place),
                });
            }
        }
        let (by_name, globs): (Vec<&Use>, Vec<&Use>) = module
            .uses
            .iter()
            .filter(|used| visible(used.public))
            .filter(|used| used.called.as_deref().is_none_or(|called| called == name))
            .partition(|used| used.called.is_some());
        for used in by_name {
            if let Some(found) = self.at_path(at, &used.path, asked) {
                return Some(found);
            }
        }
        for glob in globs {
            if let Some(Found::Module(module)) = self.at_path(at, &glob.path, asked)
                && let Some(found) = self.named(&module, name, sees, asked)
            {
                return Some(found);
            }
        }
        None
    }

    pub(crate) fn at_path(
        &self,
        from: &Place,
        path: &[String],
        asked: &mut Vec<(Place, String)>,
    ) -> Option<Found> {
        let (first, rest) = path.split_first()?;
        let mut found = match first.as_str() {
            "crate" => Found::Module(Place::root(&from.krate)),
            "self" => Found::Module(from.clone()),
            "super" => {
                let mut parent = from.clone();
                parent.path.pop();
                Found::Module(parent)
            }
            name => match self.named(from, name, Sees::All, asked) {
                Some(found) => found,
                None if self.read.contains_key(name) => Found::Module(Place::root(name)),
                None => Found::Outside(vec![name.to_owned()]),
            },
        };
        for name in rest {
            found = match found {
                Found::Module(module) if name == "super" => {
                    let mut parent = module;
                    parent.path.pop();
                    Found::Module(parent)
                }
                Found::Module(module) => self.named(&module, name, Sees::All, asked)?,
                Found::Item(_) => return None,
                Found::Outside(mut path) => {
                    path.push(name.clone());
                    Found::Outside(path)
                }
            };
        }
        Some(found)
    }

    pub(crate) fn resolved(&self, from: &Place, path: &[String]) -> Option<(Found, usize)> {
        (1..=path.len()).rev().find_map(|end| {
            let found = self.at_path(from, &path[..end], &mut Vec::new())?;
            Some((found, end))
        })
    }

    pub(crate) fn macro_at(&self, from: &Place, path: &[String]) -> Segments {
        let imported = path.first().and_then(|first| {
            self.uses_in(from)
                .filter(|used| used.called.as_ref() == Some(first))
                .find_map(
                    |used| match self.at_path(from, &used.path, &mut Vec::new()) {
                        Some(Found::Outside(outside)) => Some(outside),
                        _ => None,
                    },
                )
        });
        match imported {
            Some(imported) => imported.into_iter().chain(path[1..].to_vec()).collect(),
            None => path.to_vec(),
        }
    }

    fn uses_in(&self, module: &Place) -> impl Iterator<Item = &Use> {
        self.read
            .get(&module.krate)
            .and_then(|modules| modules.get(&module.path))
            .into_iter()
            .flat_map(|module| &module.uses)
    }

    pub(crate) fn mentioned(&self, from: &Place, path: &[String]) -> anyhow::Result<Option<Place>> {
        match self.resolved(from, path) {
            Some((Found::Item(place), _)) => Ok(Some(place)),
            Some((Found::Outside(_), _)) if !self.imports_what_it_cannot_find(from, &path[0]) => {
                Ok(None)
            }
            _ => bail!(
                "{} mentions {}, and its declaration was not found: declare it outside a macro",
                from.full(),
                path.join("::")
            ),
        }
    }

    fn imports_what_it_cannot_find(&self, from: &Place, name: &str) -> bool {
        self.uses_in(from)
            .filter(|used| used.called.as_deref() == Some(name))
            .any(|used| self.at_path(from, &used.path, &mut Vec::new()).is_none())
    }

    fn has_member(&self, item: &Place, name: &str) -> bool {
        let Some((called, module)) = item.path.split_last() else {
            return false;
        };
        let Some(modules) = self.read.get(&item.krate) else {
            return false;
        };
        let declares = modules
            .get(module)
            .into_iter()
            .flat_map(|module| &module.items)
            .filter(|item| declared(item).is_some_and(|(name, _)| name == *called))
            .any(|item| declares_member(item, name));
        if declares {
            return true;
        }
        modules.iter().any(|(path, module)| {
            let from = Place {
                krate: item.krate.clone(),
                path: path.clone(),
            };
            module
                .items
                .iter()
                .filter_map(|item| implements_member(item, name))
                .any(|path| {
                    self.at_path(&from, &path, &mut Vec::new()) == Some(Found::Item(item.clone()))
                })
        })
    }
}

#[derive(Default)]
struct FirstNames(BTreeSet<String>);

impl<'ast> Visit<'ast> for FirstNames {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        if path.segments.len() > 1 {
            self.0
                .extend(path.segments.first().map(|first| first.ident.to_string()));
        }
        visit::visit_path(self, path);
    }
}

fn source_of(crates: &Path, krate: &str) -> Option<PathBuf> {
    [krate.to_owned(), krate.replace('_', "-")]
        .iter()
        .map(|directory| crates.join(directory).join("src"))
        .find(|source| source.join("lib.rs").exists())
}

fn parsed(file: &Path) -> anyhow::Result<Vec<Item>> {
    let text =
        std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    let parsed =
        syn::parse_file(&text).with_context(|| format!("cannot parse {}", file.display()))?;
    Ok(parsed.items)
}

fn read_module(
    items: Vec<Item>,
    dir: &Path,
    path: Segments,
    modules: &mut Modules,
) -> anyhow::Result<()> {
    let mut module = Module::default();
    let handed_to_macros: Vec<Item> = items.iter().flat_map(modules_handed_to_a_macro).collect();
    for mut item in items.into_iter().chain(handed_to_macros) {
        match &mut item {
            Item::Mod(inner) if !only_in_tests(&inner.attrs) => {
                let name = inner.ident.to_string();
                let inner_dir = dir.join(&name);
                let items = match inner.content.take() {
                    Some((_, items)) => items,
                    None => {
                        let beside = dir.join(format!("{name}.rs"));
                        parsed(&if beside.exists() {
                            beside
                        } else {
                            inner_dir.join("mod.rs")
                        })?
                    }
                };
                let mut inner_path = path.clone();
                inner_path.push(name);
                read_module(items, &inner_dir, inner_path, modules)?;
            }
            Item::Mod(_) => continue,
            Item::Impl(block) if only_in_tests(&block.attrs) => continue,
            Item::Use(used) => {
                let public = is_public(&used.vis);
                flatten(&used.tree, &mut Vec::new(), public, &mut module.uses);
                continue;
            }
            _ => {}
        }
        module.items.push(item);
    }
    modules.insert(path, module);
    Ok(())
}

fn modules_handed_to_a_macro(item: &Item) -> Vec<Item> {
    let Item::Macro(called) = item else {
        return Vec::new();
    };
    let handed = called.mac.parse_body::<syn::File>();
    let mut items = handed.map(|file| file.items).unwrap_or_default();
    items.retain(|item| matches!(item, Item::Mod(_)));
    items
}

pub(crate) fn only_in_tests(attributes: &[syn::Attribute]) -> bool {
    attributes.iter().any(|attribute| {
        attribute.path().is_ident("cfg")
            && attribute
                .parse_args::<syn::Path>()
                .is_ok_and(|condition| condition.is_ident("test"))
    })
}

fn flatten(tree: &UseTree, path: &mut Segments, public: bool, uses: &mut Vec<Use>) {
    let mut add = |last: Option<String>, called: Option<String>| {
        let mut path = path.clone();
        path.extend(last.filter(|last| last != "self"));
        uses.push(Use {
            public,
            path,
            called,
        });
    };
    match tree {
        UseTree::Path(inner) => {
            path.push(inner.ident.to_string());
            flatten(&inner.tree, path, public, uses);
            path.pop();
        }
        UseTree::Name(name) if name.ident == "self" => add(None, path.last().cloned()),
        UseTree::Name(name) => add(Some(name.ident.to_string()), Some(name.ident.to_string())),
        UseTree::Rename(name) => add(Some(name.ident.to_string()), Some(name.rename.to_string())),
        UseTree::Glob(_) => add(None, None),
        UseTree::Group(group) => {
            for tree in &group.items {
                flatten(tree, path, public, uses);
            }
        }
    }
}

pub(crate) fn is_public(visibility: &Visibility) -> bool {
    matches!(visibility, Visibility::Public(_))
}

pub(crate) fn declared(item: &Item) -> Option<(String, &Visibility)> {
    let (name, visibility) = match item {
        Item::Const(item) => (&item.ident, &item.vis),
        Item::Enum(item) => (&item.ident, &item.vis),
        Item::Fn(item) => (&item.sig.ident, &item.vis),
        Item::Mod(item) => (&item.ident, &item.vis),
        Item::Static(item) => (&item.ident, &item.vis),
        Item::Struct(item) => (&item.ident, &item.vis),
        Item::Trait(item) => (&item.ident, &item.vis),
        Item::Type(item) => (&item.ident, &item.vis),
        _ => return None,
    };
    Some((name.to_string(), visibility))
}

fn declares_member(item: &Item, name: &str) -> bool {
    match item {
        Item::Enum(item) => item.variants.iter().any(|variant| variant.ident == name),
        Item::Struct(item) => match &item.fields {
            Fields::Named(fields) => fields.named.iter().any(|field| {
                is_public(&field.vis) && field.ident.as_ref().is_some_and(|ident| ident == name)
            }),
            _ => false,
        },
        Item::Trait(item) => item.items.iter().any(|item| match item {
            TraitItem::Fn(function) => function.sig.ident == name,
            TraitItem::Const(constant) => constant.ident == name,
            _ => false,
        }),
        _ => false,
    }
}

fn implements_member(item: &Item, name: &str) -> Option<Segments> {
    let Item::Impl(block) = item else {
        return None;
    };
    let of_a_trait = block.trait_.is_some();
    let has = block.items.iter().any(|item| match item {
        ImplItem::Fn(function) => {
            function.sig.ident == name && (of_a_trait || is_public(&function.vis))
        }
        ImplItem::Const(constant) => {
            constant.ident == name && (of_a_trait || is_public(&constant.vis))
        }
        _ => false,
    });
    has.then(|| implementor(block)).flatten()
}

pub(crate) fn implementor(block: &syn::ItemImpl) -> Option<Segments> {
    let Type::Path(implementor) = &*block.self_ty else {
        return None;
    };
    Some(names_of(&implementor.path))
}

pub(crate) fn names_of(path: &syn::Path) -> Segments {
    path.segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect()
}

#[test]
fn a_name_is_looked_up_on_the_very_type_the_crate_exports() {
    let crates = tempfile::tempdir().unwrap();
    for (file, text) in [
        (
            "front/src/lib.rs",
            "mod hidden; pub mod open; pub use back::{Machine as Engine, Mode, listed::Mood}; pub use hidden::*; pub use jiff::Span; use back::Secret;",
        ),
        (
            "front/src/hidden.rs",
            "pub struct Desk { pub lamp: u8, drawer: u8 } struct Shy; pub trait Sits { fn sit(&self); }",
        ),
        (
            "front/src/open.rs",
            "pub struct Door; impl Door { pub fn knock() {} }",
        ),
        (
            "back/src/lib.rs",
            "mod parts; list! { mod other; pub mod listed; } pub use parts::Machine; pub struct Secret; pub enum Mode { Fast }",
        ),
        (
            "back/src/parts.rs",
            "pub struct Machine; mod more; #[cfg(test)] impl Machine { pub fn only_tested() {} }",
        ),
        (
            "back/src/parts/more.rs",
            "use super::*; impl Machine { pub fn start(&self) {} fn oil(&self) {} } impl Default for Machine { fn default() -> Self { Machine } }",
        ),
        ("back/src/listed.rs", "pub enum Mood { Glad }"),
        (
            "back/src/other.rs",
            "struct Machine; impl Machine { pub fn stop(&self) {} } impl crate::Mode { pub fn next() {} }",
        ),
    ] {
        let path = crates.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let api = Api::of(crates.path(), "front").unwrap();
    for passes in [
        "Engine::start",
        "Engine::start(&self)",
        "Engine::default",
        "Mode::Fast",
        "Mode::next",
        "Mood::Glad",
        "Desk::lamp",
        "Sits::sit",
        "front::Desk",
        "front::open::Door",
        "front::open::Door::knock",
        "front::Span",
        "std::fs::read",
        "Engine",
        "plain words",
    ] {
        assert_eq!(api.fault(passes), None, "{passes}");
    }
    for refused in [
        "Engine::stop",
        "Engine::oil",
        "Engine::only_tested",
        "Machine::start",
        "Mode::Slow",
        "Mood::Sad",
        "Mode::Fast::more",
        "Desk::drawer",
        "Desk::knock",
        "Secret::new",
        "Shy::new",
        "Door::knock",
        "front::hidden::Desk",
        "Span::new",
    ] {
        assert!(api.fault(refused).is_some(), "{refused} must be refused");
    }
}
