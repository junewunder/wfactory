use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, strip_shebang, tokenize};

pub fn code_words(source: &str) -> Vec<&str> {
    let mut offset = strip_shebang(source).unwrap_or(0);
    let mut words = Vec::new();
    for token in tokenize(&source[offset..], FrontmatterAllowed::Yes) {
        let end = offset + token.len as usize;
        if !matches!(
            token.kind,
            TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        ) {
            words.push(&source[offset..end]);
        }
        offset = end;
    }
    words
}
