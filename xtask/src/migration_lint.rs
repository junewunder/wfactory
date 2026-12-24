use std::path::Path;

use anyhow::{Context, bail};
use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};

pub const LISTED_IN: &str = "crates/store/src/schema.rs";

const LANDED_WITH_SQL_APART: usize = 38;

const SHARES_A_LINE: &str = "a migration shares a source line with its neighbour in MIGRATIONS, so the next one added would rewrite that line and collide with another branch's: write each entry as Migration { name, sql, then } on lines of its own";

const SQL_APART: &str = "a new migration keeps its SQL outside its entry in MIGRATIONS, so two branches collide in a second place: write the SQL in the entry's sql field, with no constant of its own";

const NO_LIST: &str = "no const MIGRATIONS with a list of entries: keep the store's migrations in that one list, or point xtask/src/migration_lint.rs at where it moved";

#[derive(Debug, PartialEq, Eq)]
pub struct Problem {
    pub line: usize,
    pub why: &'static str,
}

struct Token<'source> {
    text: &'source str,
    is_literal: bool,
    first_line: usize,
    last_line: usize,
}

fn tokens(source: &str) -> Vec<Token<'_>> {
    let mut found = Vec::new();
    let mut offset = 0;
    let mut line = 1;
    for token in tokenize(source, FrontmatterAllowed::Yes) {
        let text = &source[offset..offset + token.len as usize];
        offset += text.len();
        let first_line = line;
        line += text.matches('\n').count();
        if !matches!(
            token.kind,
            TokenKind::Whitespace | TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
        ) {
            found.push(Token {
                text,
                is_literal: matches!(token.kind, TokenKind::Literal { .. }),
                first_line,
                last_line: line,
            });
        }
    }
    found
}

fn list<'tokens, 'source>(tokens: &'tokens [Token<'source>]) -> Option<&'tokens [Token<'source>]> {
    let named = tokens
        .windows(2)
        .position(|pair| pair[0].text == "const" && pair[1].text == "MIGRATIONS")?;
    let equals = named + tokens[named..].iter().position(|t| t.text == "=")?;
    let open = equals + tokens[equals..].iter().position(|t| t.text == "[")?;
    let mut depth = 0usize;
    for (at, token) in tokens.iter().enumerate().skip(open) {
        match token.text {
            "[" | "(" | "{" => depth += 1,
            "]" | ")" | "}" => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 {
            return Some(&tokens[open..=at]);
        }
    }
    None
}

fn entries<'tokens, 'source>(inside: &'tokens [Token<'source>]) -> Vec<&'tokens [Token<'source>]> {
    let mut depth = 0usize;
    inside
        .split_inclusive(|token| {
            match token.text {
                "[" | "(" | "{" => depth += 1,
                "]" | ")" | "}" => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth == 0 && token.text == ","
        })
        .collect()
}

fn holds_its_sql(entry: &[Token<'_>]) -> bool {
    entry
        .windows(3)
        .any(|field| field[0].text == "sql" && field[1].text == ":" && field[2].is_literal)
}

pub fn problems(source: &str) -> Vec<Problem> {
    let tokens = tokens(source);
    let Some([open, inside @ .., close]) = list(&tokens) else {
        return vec![Problem {
            line: 1,
            why: NO_LIST,
        }];
    };
    let mut found = Vec::new();
    let mut taken = open.last_line;
    for (at, entry) in entries(inside).into_iter().enumerate() {
        let (Some(first), Some(last)) = (entry.first(), entry.last()) else {
            continue;
        };
        if first.first_line <= taken {
            found.push(Problem {
                line: first.first_line,
                why: SHARES_A_LINE,
            });
        }
        if at >= LANDED_WITH_SQL_APART && !holds_its_sql(entry) {
            found.push(Problem {
                line: first.first_line,
                why: SQL_APART,
            });
        }
        taken = last.last_line;
    }
    if close.first_line <= taken {
        found.push(Problem {
            line: close.first_line,
            why: SHARES_A_LINE,
        });
    }
    found
}

pub fn scan(root: &Path) -> anyhow::Result<Vec<Problem>> {
    let source = std::fs::read_to_string(root.join(LISTED_IN))
        .with_context(|| format!("cannot read {LISTED_IN}, which holds the store's migrations"))?;
    Ok(problems(&source))
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let found = scan(root)?;
    if found.is_empty() {
        return Ok(());
    }
    for problem in &found {
        eprintln!("{}:{}: {}", LISTED_IN, problem.line, problem.why);
    }
    bail!(
        "{} problem(s) in the store's list of migrations",
        found.len()
    )
}

#[cfg(test)]
mod tests {
    use super::{LANDED_WITH_SQL_APART, NO_LIST, Problem, SHARES_A_LINE, SQL_APART, problems};

    fn listing(entries: &str) -> String {
        format!("const MIGRATIONS: &[Migration] = &[\n{entries}];\n")
    }

    fn at(line: usize, why: &'static str) -> Problem {
        Problem { line, why }
    }

    #[test]
    fn bare_names_packed_on_a_line_are_found_and_the_message_names_the_fix() {
        let packed = listing("    FIRST, SECOND,\n    THIRD,\n");
        assert_eq!(problems(&packed), vec![at(2, SHARES_A_LINE)]);
        assert!(SHARES_A_LINE.contains("write each entry as Migration { name, sql, then }"));
    }

    #[test]
    fn an_entry_that_starts_where_the_one_before_or_the_list_ends_is_found() {
        let entry = "Migration {\n        name: \"a\",\n        sql: \"x, [\n\",\n    }";
        assert!(problems(&listing(&format!("    {entry},\n    {entry},\n"))).is_empty());
        assert_eq!(
            problems(&listing(&format!("    {entry}, {entry},\n"))),
            vec![at(6, SHARES_A_LINE)]
        );
        assert_eq!(
            problems("const MIGRATIONS: [Migration; 1] = [FIRST];"),
            vec![at(1, SHARES_A_LINE), at(1, SHARES_A_LINE)]
        );
    }

    #[test]
    fn only_a_landed_migration_may_keep_its_sql_in_a_constant() {
        let apart = "    Migration {\n        sql: VERSION,\n    },\n";
        let landed = apart.repeat(LANDED_WITH_SQL_APART);
        assert!(problems(&listing(&landed)).is_empty());
        let inline = "    Migration {\n        sql: \"CREATE TABLE a (b);\",\n    },\n";
        assert!(problems(&listing(&format!("{landed}{inline}"))).is_empty());
        let next = 2 + 3 * LANDED_WITH_SQL_APART;
        assert_eq!(
            problems(&listing(&format!("{landed}{apart}"))),
            vec![at(next, SQL_APART)]
        );
    }

    #[test]
    fn a_source_with_no_list_is_not_passed_over() {
        assert_eq!(
            problems("const MIGRATIONS_OF_BIRDS: u8 = 1;"),
            vec![at(1, NO_LIST)]
        );
    }
}
