use quote::{ToTokens, format_ident};
use syn::visit_mut::{self, VisitMut};
use syn::{
    Expr, FnArg, Generics, ItemImpl, NamedArg, Path, PathSegment, ReceiverKind, ReturnType, Safety,
    Signature, Token, Type, TypeParamBound, TypePath, punctuated::Punctuated,
};

use crate::api::names_of;
#[cfg(test)]
use crate::api::{Api, Place};
use crate::names::{Called, Names};

struct NamedByLastSegment;

impl VisitMut for NamedByLastSegment {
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

struct NamedByWhatItIs<'n>(&'n Names<'n>);

impl NamedByWhatItIs<'_> {
    fn rename(&self, path: &mut Path, up_to: usize) -> usize {
        let names = names_of(path);
        let Some(Called { names, instead_of }) = self.0.of(&names[..up_to]) else {
            return up_to;
        };
        let arguments = path.segments[instead_of - 1].arguments.clone();
        let after = path.segments.iter().skip(instead_of).cloned();
        let length = names.len();
        let mut called: Vec<PathSegment> = names
            .iter()
            .map(|name| PathSegment::from(format_ident!("{name}")))
            .collect();
        if let Some(last) = called.last_mut() {
            last.arguments = arguments;
        }
        path.segments = called.into_iter().chain(after).collect();
        path.leading_colon = None;
        up_to - instead_of + length
    }
}

impl VisitMut for NamedByWhatItIs<'_> {
    fn visit_type_path_mut(&mut self, path: &mut TypePath) {
        let Some(of) = &mut path.qself else {
            return self.visit_path_mut(&mut path.path);
        };
        self.visit_type_mut(&mut of.ty);
        if of.position > 0 {
            of.position = self.rename(&mut path.path, of.position);
        }
        for segment in &mut path.path.segments {
            self.visit_path_arguments_mut(&mut segment.arguments);
        }
    }

    fn visit_path_mut(&mut self, path: &mut Path) {
        self.rename(path, path.segments.len());
        visit_mut::visit_path_mut(self, path);
    }

    fn visit_named_arg_mut(&mut self, argument: &mut NamedArg) {
        argument.name = None;
        visit_mut::visit_named_arg_mut(self, argument);
    }

    fn visit_expr_mut(&mut self, expression: &mut Expr) {
        NamedByLastSegment.visit_expr_mut(expression);
    }
}

pub fn ty(names: &Names<'_>, ty: &Type) -> String {
    let mut ty = ty.clone();
    NamedByWhatItIs(names).visit_type_mut(&mut ty);
    spaced(&ty)
}

pub fn constant(names: &Names<'_>, ty: &Type) -> String {
    match ty {
        Type::Array(array) => format!("[{}; _]", self::ty(names, &array.elem)),
        _ => self::ty(names, ty),
    }
}

pub fn path(names: &Names<'_>, path: &Path) -> String {
    let mut path = path.clone();
    NamedByWhatItIs(names).visit_path_mut(&mut path);
    spaced(&path)
}

pub fn generics(names: &Names<'_>, generics: &Generics) -> (String, String) {
    let names = names.within(generics);
    let mut generics = generics.clone();
    NamedByWhatItIs(&names).visit_generics_mut(&mut generics);
    let bounds = generics
        .where_clause
        .take()
        .map(|clause| format!(" {}", spaced(&clause).trim_end_matches(',')))
        .unwrap_or_default();
    (spaced(&generics), bounds)
}

pub fn opening(names: &Names<'_>, block: &ItemImpl) -> String {
    let (parameters, clause) = generics(names, &block.generics);
    let of = ty(&names.within(&block.generics), &block.self_ty);
    format!("impl{parameters} {of}{clause}")
}

pub fn declaration(
    names: &Names<'_>,
    of: &Generics,
    bounds: Option<&Punctuated<TypeParamBound, Token![+]>>,
) -> String {
    let names = names.within(of);
    let (parameters, clause) = generics(&names, of);
    let mut bounds: Vec<String> = bounds
        .into_iter()
        .flatten()
        .map(|bound| {
            let mut bound = bound.clone();
            NamedByWhatItIs(&names).visit_type_param_bound_mut(&mut bound);
            spaced(&bound)
        })
        .collect();
    bounds.sort();
    let colon = if bounds.is_empty() { "" } else { ": " };
    format!("{parameters}{colon}{}{clause}", bounds.join(" + "))
}

pub fn signature(names: &Names<'_>, signature: &Signature) -> String {
    let names = &names.within(&signature.generics);
    let (parameters, bounds) = generics(names, &signature.generics);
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
                ReceiverKind::Typed(_, held) => format!("self: {}", ty(names, held)),
                _ => String::from("self"),
            },
            FnArg::Typed(typed) => ty(names, &typed.ty),
        })
        .collect();
    let gives = match &signature.output {
        ReturnType::Default => String::new(),
        ReturnType::Type(_, given) => format!(" -> {}", ty(names, given)),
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

#[cfg(test)]
fn named_as_written<T>(look: impl FnOnce(&Names<'_>) -> T) -> T {
    let api = Api {
        exporter: String::from("front"),
        read: std::collections::BTreeMap::new(),
    };
    look(&Names::new(
        &api,
        &std::collections::BTreeMap::new(),
        &Place::root("front"),
    ))
}

#[test]
fn a_constant_list_may_grow() {
    let of = |text: &str| {
        named_as_written(|names| constant(names, &syn::parse_str::<Type>(text).unwrap()))
    };
    assert_eq!(of("[Mood; 3]"), "[Mood; _]");
    assert_eq!(of("[Mood; 4]"), "[Mood; _]");
    assert_eq!(of("&'static str"), "&'static str");
}

#[test]
fn a_signature_is_told_by_its_types_and_not_by_the_names_of_its_arguments() {
    let of = |text: &str| {
        named_as_written(|names| signature(names, &syn::parse_str::<Signature>(text).unwrap()))
    };
    for (text, said) in [
        (
            "fn ask(&mut self, unit: &jiff::Span, why: impl Into<String>) -> anyhow::Result<std::vec::Vec<u8>>",
            "(&mut self, &jiff::Span, impl Into<String>) -> anyhow::Result<Vec<u8>>",
        ),
        (
            "fn hold<'a, T: 'static + Send>(mut self, held: &'a mut [T; 4], all: &'a [T]) where T: core::fmt::Debug,",
            "<'a, T: 'static + Send>(self, &'a mut [T; 4], &'a [T]) where T: std::fmt::Debug",
        ),
        (
            "fn run(work: &dyn for<'a> Fn(&'a str, u8,) -> Option<<Self as Plan>::Step>) -> impl Iterator<Item = (u8, T::Out)>",
            "(&dyn for<'a> Fn(&'a str, u8) -> Option<<Self as Plan>::Step>) -> impl Iterator<Item = (u8, T::Out)>",
        ),
        (
            "fn each(work: fn(path: &jiff::Span) -> u8)",
            "(fn(&jiff::Span) -> u8)",
        ),
        (
            "fn keep(at: [u8; inner::MOST]) -> <u8 as std::ops::Add<std::option::Option<u8>>>::Output",
            "([u8; MOST]) -> <u8 as std::ops::Add<Option<u8>>>::Output",
        ),
    ] {
        assert_eq!(of(text), said);
    }
    assert_ne!(of("fn a() -> std::fmt::Result"), of("fn a() -> Result"));
}
