use quote::ToTokens;
use syn::visit_mut::{self, VisitMut};
use syn::{
    FnArg, Generics, Path, ReceiverKind, ReturnType, Safety, Signature, Token, Type,
    TypeParamBound, TypePath, punctuated::Punctuated,
};

use crate::api::names_of;

struct NamedByLastSegment;

impl VisitMut for NamedByLastSegment {
    fn visit_type_path_mut(&mut self, path: &mut TypePath) {
        match &mut path.qself {
            Some(qself) => self.visit_type_mut(&mut qself.ty),
            None => self.visit_path_mut(&mut path.path),
        }
    }

    fn visit_path_mut(&mut self, path: &mut Path) {
        let names = names_of(path);
        let in_modules = names.split_last().is_some_and(|(_, modules)| {
            modules
                .iter()
                .all(|name| name.starts_with(char::is_lowercase))
        });
        if in_modules && let Some(last) = path.segments.pop() {
            path.leading_colon = None;
            path.segments = std::iter::once(last).collect();
        }
        visit_mut::visit_path_mut(self, path);
    }
}

pub fn ty(ty: &Type) -> String {
    let mut ty = ty.clone();
    NamedByLastSegment.visit_type_mut(&mut ty);
    spaced(&ty)
}

pub fn constant(ty: &Type) -> String {
    match ty {
        Type::Array(array) => format!("[{}; _]", self::ty(&array.elem)),
        _ => self::ty(ty),
    }
}

pub fn path(path: &Path) -> String {
    let mut path = path.clone();
    NamedByLastSegment.visit_path_mut(&mut path);
    spaced(&path)
}

pub fn generics(generics: &Generics) -> (String, String) {
    let mut generics = generics.clone();
    NamedByLastSegment.visit_generics_mut(&mut generics);
    let bounds = generics
        .where_clause
        .take()
        .map(|clause| format!(" {}", spaced(&clause).trim_end_matches(',')))
        .unwrap_or_default();
    (spaced(&generics), bounds)
}

pub fn declaration(
    of: &Generics,
    bounds: Option<&Punctuated<TypeParamBound, Token![+]>>,
) -> String {
    let (parameters, clause) = generics(of);
    let mut bounds: Vec<String> = bounds
        .into_iter()
        .flatten()
        .map(|bound| {
            let mut bound = bound.clone();
            NamedByLastSegment.visit_type_param_bound_mut(&mut bound);
            spaced(&bound)
        })
        .collect();
    bounds.sort();
    let colon = if bounds.is_empty() { "" } else { ": " };
    format!("{parameters}{colon}{}{clause}", bounds.join(" + "))
}

pub fn signature(signature: &Signature) -> String {
    let (parameters, bounds) = generics(&signature.generics);
    let takes: Vec<String> = signature
        .inputs
        .iter()
        .map(|input| match input {
            FnArg::Receiver(receiver) => match &receiver.kind {
                ReceiverKind::Reference(_, lifetime, mutability) => format!(
                    "&{}{}self",
                    lifetime
                        .as_ref()
                        .map(|lifetime| format!("{lifetime} "))
                        .unwrap_or_default(),
                    mutability.map_or("", |_| "mut ")
                ),
                ReceiverKind::Typed(_, held) => format!("self: {}", ty(held)),
                _ => String::from("self"),
            },
            FnArg::Typed(typed) => ty(&typed.ty),
        })
        .collect();
    let gives = match &signature.output {
        ReturnType::Default => String::new(),
        ReturnType::Type(_, given) => format!(" -> {}", ty(given)),
    };
    let mut said = format!("{parameters}({}){gives}{bounds}", takes.join(", "));
    for (holds, qualifier) in [
        (signature.asyncness.is_some(), ", async"),
        (matches!(signature.safety, Safety::Unsafe(_)), ", unsafe"),
    ] {
        said.push_str(if holds { qualifier } else { "" });
    }
    if let Some(abi) = &signature.abi {
        said.push_str(&format!(", {}", spaced(abi)));
    }
    said
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '\''
}

fn pieces(printed: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut rest = printed.trim_start();
    while let Some(first) = rest.chars().next() {
        let length = if is_word(first) {
            rest.find(|c| !is_word(c)).unwrap_or(rest.len())
        } else if rest.starts_with("::") || rest.starts_with("->") {
            2
        } else {
            first.len_utf8()
        };
        let (piece, after) = rest.split_at(length);
        pieces.push(piece);
        rest = after.trim_start();
    }
    pieces
}

fn spaced(tokens: &impl ToTokens) -> String {
    const APART: [&str; 3] = ["->", "=", "+"];
    let printed = tokens.to_token_stream().to_string();
    let pieces = pieces(&printed);
    let mut said = String::new();
    let mut before = "";
    for (at, piece) in pieces.iter().copied().enumerate() {
        let closes = |next: &&str| [")", ">", "]"].contains(next);
        if piece == "," && pieces.get(at + 1).is_some_and(closes) {
            continue;
        }
        let after_a_word = before.ends_with(is_word) || before == ">";
        let apart = [",", ";", ":"].contains(&before)
            || APART.contains(&before)
            || APART.contains(&piece)
            || after_a_word && (piece.starts_with(is_word) || piece == "&")
            || (before == "mut" || before.starts_with('\'')) && ["[", "("].contains(&piece);
        if apart && !said.is_empty() {
            said.push(' ');
        }
        said.push_str(piece);
        before = piece;
    }
    said
}

#[test]
fn a_constant_list_may_grow() {
    let of = |text: &str| constant(&syn::parse_str::<Type>(text).unwrap());
    assert_eq!(of("[crate::Mood; 3]"), "[Mood; _]");
    assert_eq!(of("[Mood; 4]"), "[Mood; _]");
    assert_eq!(of("&'static str"), "&'static str");
}

#[test]
fn a_signature_is_told_by_its_types_and_not_by_names_or_where_types_come_from() {
    let of = |text: &str| signature(&syn::parse_str::<Signature>(text).unwrap());
    for (text, said) in [
        (
            "fn ask(&mut self, unit: &crate::unit::Unit, why: impl Into<String>) -> anyhow::Result<Vec<u8>>",
            "(&mut self, &Unit, impl Into<String>) -> Result<Vec<u8>>",
        ),
        (
            "fn hold<'a, T: 'static + Send>(mut self, held: &'a mut [T; 4], all: &'a [T]) where T: std::fmt::Debug,",
            "<'a, T: 'static + Send>(self, &'a mut [T; 4], &'a [T]) where T: Debug",
        ),
        (
            "fn run(work: &dyn for<'a> Fn(&'a str, u8,) -> Option<<Self as Plan>::Step>) -> impl Iterator<Item = (u8, T::Out)>",
            "(&dyn for<'a> Fn(&'a str, u8) -> Option<<Self as Plan>::Step>) -> impl Iterator<Item = (u8, T::Out)>",
        ),
    ] {
        assert_eq!(of(text), said);
    }
    assert_eq!(
        of("fn a(one: std::path::PathBuf)"),
        of("fn a(another: PathBuf)")
    );
}
