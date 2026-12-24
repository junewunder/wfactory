use std::ops::Range;

use ra_ap_rustc_lexer::{FrontmatterAllowed, LiteralKind, TokenKind, tokenize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tree {
    Word(Range<usize>),
    Text(Range<usize>),
    Mark(Range<usize>),
    Group { at: Range<usize>, within: Vec<Tree> },
}

impl Tree {
    pub fn at(&self) -> &Range<usize> {
        match self {
            Tree::Word(at) | Tree::Text(at) | Tree::Mark(at) | Tree::Group { at, .. } => at,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Part<'a> {
    pub source: &'a str,
    pub trees: &'a [Tree],
}

impl<'a> Part<'a> {
    pub fn text(&self) -> &'a str {
        match (self.trees.first(), self.trees.last()) {
            (Some(first), Some(last)) => &self.source[first.at().start..last.at().end],
            _ => "",
        }
    }

    pub fn indent(&self) -> &'a str {
        let start = self.trees.first().map_or(0, |first| first.at().start);
        let before = &self.source[..start];
        &before[before.trim_end_matches([' ', '\t']).len()..]
    }

    pub fn of(&self, tree: &Tree) -> &'a str {
        &self.source[tree.at().clone()]
    }

    pub fn only(&self, range: Range<usize>) -> Part<'a> {
        Part {
            source: self.source,
            trees: &self.trees[range],
        }
    }

    pub fn is(&self, at: usize, token: &str) -> bool {
        self.trees
            .get(at)
            .is_some_and(|tree| !matches!(tree, Tree::Group { .. }) && self.of(tree) == token)
    }

    pub fn opens(&self, at: usize, delimiter: char) -> bool {
        self.trees.get(at).is_some_and(|tree| {
            matches!(tree, Tree::Group { .. }) && self.of(tree).starts_with(delimiter)
        })
    }

    pub fn word(&self, at: usize) -> Option<&'a str> {
        match self.trees.get(at)? {
            word @ Tree::Word(_) => Some(self.of(word)),
            _ => None,
        }
    }

    pub fn tokens(&self) -> Vec<&'a str> {
        fn all<'a>(source: &'a str, trees: &[Tree], found: &mut Vec<&'a str>) {
            for tree in trees {
                let text = &source[tree.at().clone()];
                match tree {
                    Tree::Group { within, .. } => {
                        found.push(&text[..1]);
                        let before = found.len();
                        all(source, within, found);
                        if found.len() > before && found.last() == Some(&",") {
                            found.pop();
                        }
                        found.push(&text[text.len() - 1..]);
                    }
                    _ => found.push(text),
                }
            }
        }
        let mut found = Vec::new();
        all(self.source, self.trees, &mut found);
        found
    }
}

pub fn trees(source: &str) -> Option<Vec<Tree>> {
    let mut open: Vec<(usize, char, Vec<Tree>)> = Vec::new();
    let mut trees = Vec::new();
    let mut start = 0;
    for token in tokenize(source, FrontmatterAllowed::No) {
        let at = start..start + token.len as usize;
        start = at.end;
        let mut group = |closes: char| {
            open.push((at.start, closes, std::mem::take(&mut trees)));
        };
        match token.kind {
            TokenKind::Whitespace => {}
            TokenKind::LineComment { .. } | TokenKind::BlockComment { .. } => return None,
            TokenKind::OpenBrace => group('}'),
            TokenKind::OpenBracket => group(']'),
            TokenKind::OpenParen => group(')'),
            TokenKind::CloseBrace | TokenKind::CloseBracket | TokenKind::CloseParen => {
                let (opened, closes, outside) = open.pop()?;
                if !source[at.clone()].starts_with(closes) {
                    return None;
                }
                let within = std::mem::replace(&mut trees, outside);
                trees.push(Tree::Group {
                    at: opened..at.end,
                    within,
                });
            }
            TokenKind::Ident | TokenKind::RawIdent => trees.push(Tree::Word(at)),
            TokenKind::Literal {
                kind: LiteralKind::Str { terminated: true },
                ..
            } => trees.push(Tree::Text(at)),
            _ => trees.push(Tree::Mark(at)),
        }
    }
    open.is_empty().then_some(trees)
}
