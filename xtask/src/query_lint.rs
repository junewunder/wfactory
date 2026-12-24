use std::path::{Path, PathBuf};

use anyhow::bail;

use crate::files;
use crate::test_items::words;

const GIVES_A_FIELD: [&str; 4] = ["--raw-field=", "--field=", "-f", "-F"];
const OPERATIONS: [&str; 3] = ["query", "mutation", "subscription"];

const MESSAGE: &str = "a GraphQL query has no name, and the log names a query in place of its text, so two queries without one look alike there: write the operation and a name of its own at the start of the same string, as in \"query=query IssueRecords($owner:String!){...}\"";

#[derive(Debug, PartialEq, Eq)]
struct Unnamed {
    path: PathBuf,
    line: usize,
}

fn is_a_query_without_a_name(literal: &str) -> bool {
    let Some((_, text)) = literal.split_once('"') else {
        return false;
    };
    let text = GIVES_A_FIELD
        .iter()
        .find_map(|flag| text.strip_prefix(flag))
        .unwrap_or(text);
    let Some(("query", query)) = text.split_once('=') else {
        return false;
    };
    let query = query.trim_start_matches(|c: char| c.is_whitespace() || c == '\\');
    !OPERATIONS
        .iter()
        .filter_map(|operation| query.strip_prefix(operation))
        .filter(|rest| rest.starts_with(char::is_whitespace))
        .any(|rest| {
            rest.trim_start()
                .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        })
}

fn queries_without_a_name(source: &str) -> Vec<usize> {
    words(source)
        .iter()
        .filter(|word| is_a_query_without_a_name(word.text))
        .map(|word| word.line_in(source))
        .collect()
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let files = files::with_extension(root, "rs")?;
    let found = scan(root, &files)?;
    if found.is_empty() {
        return Ok(());
    }
    for unnamed in &found {
        eprintln!("{}:{}", unnamed.path.display(), unnamed.line);
    }
    bail!(MESSAGE)
}

fn scan(root: &Path, files: &[PathBuf]) -> anyhow::Result<Vec<Unnamed>> {
    let mut found = Vec::new();
    for path in files {
        let relative = path.strip_prefix(root).unwrap_or(path);
        let source = std::fs::read_to_string(path)?;
        for line in queries_without_a_name(&source) {
            found.push(Unnamed {
                path: relative.to_path_buf(),
                line,
            });
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::{MESSAGE, queries_without_a_name};

    #[test]
    fn a_query_without_a_name_is_found_however_it_is_given() {
        let source = r##"
let a = "query=query($id:ID!){node(id:$id){id}}";
let b = format!("query={{{VIEWER_FIELD}}}");
let c = format!("query={text}");
let d = "-fquery=mutation {close}";
let e = r#"--raw-field=query=subscription($id:ID!){id}"#;
let f = ["query=", text].concat();
let g = "query=\
    query{viewer{login}}";
"##;
        assert_eq!(queries_without_a_name(source), [2, 3, 4, 5, 6, 7, 8]);
        assert!(MESSAGE.contains("query=query IssueRecords("));
    }

    #[test]
    fn a_named_query_and_a_line_that_only_quotes_one_are_not_found() {
        let source = r##"
let a = "query=query Writers($ids:[ID!]!){nodes(ids:$ids){id}}";
let b = format!("query=mutation Close{{{FIELDS}}}");
let c = "query=\
    query Viewer{viewer{login}}";
let d = "gh api graphql -f query=query{viewer{login}}";
let e = "SELECT query FROM asked";
"##;
        assert!(queries_without_a_name(source).is_empty());
    }
}
