use std::collections::{BTreeMap, BTreeSet};

use syn::Generics;

use crate::api::{Api, Found, Place, Segments};

const PRELUDE: [(&str, &[&str]); 14] = [
    ("borrow", &["ToOwned"]),
    ("boxed", &["Box"]),
    ("clone", &["Clone"]),
    ("cmp", &["Eq", "Ord", "PartialEq", "PartialOrd"]),
    (
        "convert",
        &["AsMut", "AsRef", "From", "Into", "TryFrom", "TryInto"],
    ),
    ("default", &["Default"]),
    ("future", &["Future", "IntoFuture"]),
    (
        "iter",
        &[
            "DoubleEndedIterator",
            "ExactSizeIterator",
            "Extend",
            "FromIterator",
            "IntoIterator",
            "Iterator",
        ],
    ),
    ("marker", &["Copy", "Send", "Sized", "Sync", "Unpin"]),
    ("ops", &["Drop", "Fn", "FnMut", "FnOnce"]),
    ("option", &["Option"]),
    ("result", &["Result"]),
    ("string", &["String", "ToString"]),
    ("vec", &["Vec"]),
];

const DERIVED: [(&str, &str); 5] = [
    ("Debug", "std::fmt::Debug"),
    ("Hash", "std::hash::Hash"),
    ("thiserror::Error", ERROR),
    ("strum::Display", DISPLAY),
    ("strum::EnumString", "std::str::FromStr"),
];
pub const ERROR: &str = "std::error::Error";
pub const DISPLAY: &str = "std::fmt::Display";

pub struct Names<'a> {
    api: &'a Api,
    exported: &'a BTreeMap<Place, String>,
    from: &'a Place,
    parameters: BTreeSet<String>,
}

pub struct Called {
    pub names: Segments,
    pub instead_of: usize,
}

impl<'a> Names<'a> {
    pub fn new(api: &'a Api, exported: &'a BTreeMap<Place, String>, from: &'a Place) -> Names<'a> {
        Names {
            api,
            exported,
            from,
            parameters: BTreeSet::new(),
        }
    }

    pub fn within(&self, generics: &Generics) -> Names<'a> {
        let mut parameters = self.parameters.clone();
        parameters.extend(
            generics
                .type_params()
                .map(|parameter| parameter.ident.to_string()),
        );
        Names {
            parameters,
            ..*self
        }
    }

    pub fn of(&self, path: &[String]) -> Option<Called> {
        let first = path.first()?;
        if first == "Self" || self.parameters.contains(first) {
            return None;
        }
        let (found, instead_of) = self.api.resolved(self.from, path)?;
        let names = match found {
            Found::Item(place) => {
                let called = self.exported.get(&place).cloned();
                split(&called.unwrap_or_else(|| place.full()))
            }
            Found::Outside(path) => as_everyone_writes(path),
            Found::Module(_) => return None,
        };
        Some(Called { names, instead_of })
    }

    pub fn derived(&self, derive: &[String]) -> String {
        let written = self.api.macro_at(self.from, derive);
        let called = as_everyone_writes(written).join("::");
        DERIVED
            .iter()
            .find(|(derive, _)| *derive == called)
            .map_or(called, |(_, implements)| String::from(*implements))
    }
}

fn split(path: &str) -> Segments {
    path.split("::").map(str::to_owned).collect()
}

fn as_everyone_writes(mut path: Segments) -> Segments {
    if let Some(first) = path.first_mut()
        && ["alloc", "core"].contains(&first.as_str())
    {
        *first = String::from("std");
    }
    match path.as_slice() {
        [first, module, name]
            if first == "std"
                && PRELUDE
                    .iter()
                    .any(|(of, names)| of == module && names.contains(&name.as_str())) =>
        {
            vec![name.clone()]
        }
        _ => path,
    }
}
