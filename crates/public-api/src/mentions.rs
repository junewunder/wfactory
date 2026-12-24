use std::collections::BTreeSet;

use syn::visit::{self, Visit};
use syn::{Attribute, Expr, Generics, Pat, Path, TypeParam, TypePath};

use crate::api::{Segments, names_of};

#[derive(Default)]
pub struct Mentions {
    parameters: BTreeSet<String>,
    paths: BTreeSet<Segments>,
}

impl Mentions {
    pub fn within(generics: &Generics) -> Mentions {
        Mentions {
            parameters: generics
                .type_params()
                .map(|parameter| parameter.ident.to_string())
                .collect(),
            paths: BTreeSet::new(),
        }
    }

    pub fn of_items(&self) -> impl Iterator<Item = &Segments> {
        self.paths.iter().filter(|path| {
            path.first()
                .is_some_and(|first| first != "Self" && !self.parameters.contains(first))
        })
    }
}

impl<'ast> Visit<'ast> for Mentions {
    fn visit_type_param(&mut self, parameter: &'ast TypeParam) {
        self.parameters.insert(parameter.ident.to_string());
        visit::visit_type_param(self, parameter);
    }

    fn visit_type_path(&mut self, path: &'ast TypePath) {
        let Some(of) = &path.qself else {
            return self.visit_path(&path.path);
        };
        self.visit_type(&of.ty);
        if of.position > 0 {
            let names = names_of(&path.path);
            self.paths.insert(names[..of.position].to_vec());
        }
        for segment in &path.path.segments {
            self.visit_path_arguments(&segment.arguments);
        }
    }

    fn visit_path(&mut self, path: &'ast Path) {
        self.paths.insert(names_of(path));
        visit::visit_path(self, path);
    }

    fn visit_attribute(&mut self, _: &'ast Attribute) {}

    fn visit_expr(&mut self, _: &'ast Expr) {}

    fn visit_pat(&mut self, _: &'ast Pat) {}
}
