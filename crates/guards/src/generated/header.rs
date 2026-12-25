use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

const LINES_READ: usize = 10;
const BYTES_READ: u64 = 16 * 1024;
const LINES_ONE_MARK_TAKES: usize = 3;
const QUOTED_AT_MOST: usize = 240;
const BEGINS_A_COMMENT: [&str; 11] = [
    "//", "#", "/*", "*", "<!--", "--", ";", "%", "{-", "(*", "\"\"\"",
];
const QUOTES: [&str; 2] = ["\"\"\"", "'''"];

static SAYS_IT_IS_GENERATED: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    let begins = r"(?:^|\n|[.,;:!?]\s|[()<>|*#\[\]—–]|\s-+\s)\s*(?:(?:please\s+)?note\s+that\s+|because\s+|since\s+|as\s+|warning\s+|note\s+)?";
    let generated =
        r"(?:(?:auto|machine|automatically|mechanically|programmatically)[\s-]*)*@?generated";
    let what = r"(?:file|code|source|content|contents|module|document)";
    let ends =
        r"(?:\s*$|\s*\n|\s*[.,;:!?)\]>]+(?:\s|$)|\s+[-—–]|\s+(?:do|don.t|please|never|must)\b)";
    Regex::new(&format!(
        r"(?i){begins}(?:(?P<this>(?:this|these)\s+(?:[\w.-]+\s+){{0,3}}?(?:is|was|are|were|has\s+been|have\s+been)\s+(?:[\w-]+\s+){{0,2}}?{generated}\b)|(?P<by>(?:{what}\s+)?{generated}(?:\s+{what})?\s+(?:by|from|with|using|via|on|at|automatically)\b)|(?P<alone>(?:{what}\s+)?{generated}(?:\s+{what})?{ends})|(?P<tag>@generated\b)|(?P<it>(?:[\w'’]+\s+){{0,4}}(?:edit|modify|change|touch|alter)\s+this(?:\s+\w+){{0,2}}[\s.,;:!—–-]+(?:because\s+|since\s+|as\s+)?(?:it|which)\s+(?:is|was)\s+{generated}\b))"
    ))
});

static SPEAKS_OF_OTHER_FILES: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:not|never)\s+(?:[\w-]+\s+)?@?(?:auto-?)?generated\b|generated\s+(?:files|types|outputs|modules|sources|artifacts)\b|generated\s+(?:by|from|with|using|via)\s+(?:this|it)\b",
    )
});

static WRITES_FILES: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:generates|writes|emits|creates|produces|renders|prints|outputs)\b|(?:^|\n|[.:]\s)\s*(?:generate|write|emit|create|produce|render|print)\s",
    )
});

static SAYS_NOT_TO_EDIT: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:do[\s_-]+not|don.?t|never|must\s+not|should\s+not|can\s?not|may\s+not|not|no)[\s_-]+(?:[\w-]+\s+){0,3}(?:hand-?)?(?:edit|modif|chang|touch|alter)|\b(?:changes?|edits?|modifications?)\b[^.]{0,80}\b(?:lost|overwritten|overridden|discarded|reverted)\b",
    )
});

static OPENS_A_TEXT: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"<<[-~]?\s*['"\\]?\w|\br#+""#));

static NAMES_A_JSON_FIELD: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"^\s*"[^"]*"\s*:\s*\[?\s*""#));

fn read(regex: &'static LazyLock<Result<Regex, regex::Error>>) -> anyhow::Result<&'static Regex> {
    LazyLock::force(regex)
        .as_ref()
        .map_err(|error| anyhow::Error::new(error.clone()))
}

pub fn mark_in(file: &Path) -> anyhow::Result<Option<String>> {
    if !file.is_file() {
        return Ok(None);
    }
    let mut top = Vec::new();
    File::open(file)?.take(BYTES_READ).read_to_end(&mut top)?;
    let is_json = file
        .extension()
        .is_some_and(|ending| ending == "json" || ending == "jsonc");
    mark_among(&String::from_utf8_lossy(&top), is_json)
}

fn mark_among(text: &str, is_json: bool) -> anyhow::Result<Option<String>> {
    let mut lines: Vec<&str> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    for line in text.lines().take(LINES_READ) {
        lines.push(line);
        words.push(words_of(line, is_json)?);
        if opens_a_text(line)? {
            break;
        }
    }
    for takes in 1..=LINES_ONE_MARK_TAKES {
        for (from, together) in words.windows(takes).enumerate() {
            if is_a_mark(&words[..from].join("\n"), &together.join("\n"))? {
                let said: Vec<&str> = lines[from..from + takes]
                    .iter()
                    .map(|line| line.trim())
                    .collect();
                return Ok(Some(said.join(" ").chars().take(QUOTED_AT_MOST).collect()));
            }
        }
    }
    Ok(None)
}

fn is_a_mark(above: &str, said: &str) -> anyhow::Result<bool> {
    if !read(&SAYS_NOT_TO_EDIT)?.is_match(said) || read(&SPEAKS_OF_OTHER_FILES)?.is_match(said) {
        return Ok(false);
    }
    let writes_files = read(&WRITES_FILES)?;
    if writes_files.is_match(above) {
        return Ok(false);
    }
    Ok(read(&SAYS_IT_IS_GENERATED)?
        .captures_iter(said)
        .filter_map(|found| found.iter().skip(1).flatten().next())
        .map(|claim| &said[..claim.start()])
        .any(|before| !writes_files.is_match(before) && !ends_inside_a_quote(before)))
}

fn words_of(line: &str, is_json: bool) -> anyhow::Result<String> {
    let line = if is_json {
        read(&NAMES_A_JSON_FIELD)?.replace(line, "")
    } else {
        line.into()
    };
    let mut words = line.trim();
    loop {
        let quote = QUOTES.iter().find_map(|quote| words.strip_prefix(quote));
        let rest = quote.unwrap_or_else(|| {
            words.trim_start_matches(|c: char| {
                !c.is_alphanumeric() && !matches!(c, '@' | '"' | '\'' | '`')
            })
        });
        if rest.len() == words.len() {
            break;
        }
        words = rest;
    }
    let ends = ['*', '/', '-', '>', '#', ' ', '\t'];
    Ok(words.trim_end_matches(ends).to_owned())
}

fn opens_a_text(line: &str) -> anyhow::Result<bool> {
    let line = line.trim();
    let is_a_comment = BEGINS_A_COMMENT
        .iter()
        .chain(&QUOTES)
        .any(|begins| line.starts_with(begins));
    Ok(!is_a_comment
        && (read(&OPENS_A_TEXT)?.is_match(line)
            || QUOTES
                .iter()
                .chain(&["`"])
                .any(|quote| line.matches(quote).count() % 2 == 1)))
}

fn ends_inside_a_quote(text: &str) -> bool {
    let letters: Vec<char> = text.chars().collect();
    let is_a_letter = |at: Option<usize>| {
        at.and_then(|at| letters.get(at))
            .is_some_and(|letter| letter.is_alphanumeric())
    };
    let quotes = |quote: char| {
        letters
            .iter()
            .enumerate()
            .filter(|(at, letter)| {
                let is_an_apostrophe =
                    quote == '\'' && is_a_letter(at.checked_sub(1)) && is_a_letter(Some(at + 1));
                **letter == quote && !is_an_apostrophe
            })
            .count()
    };
    ['"', '\'', '`']
        .into_iter()
        .any(|quote| quotes(quote) % 2 == 1)
        || quotes('“') > quotes('”')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_that_says_the_file_is_generated_marks_it() {
        for text in [
            "// Code generated by protoc-gen-go. DO NOT EDIT.\n",
            "#!/bin/sh\n# This file is generated by make types. Do not edit it by hand.\n",
            "# This file is automatically @generated by a tool.\n# It is not intended for manual editing.\n",
            "/* AUTO-GENERATED FILE, DO NOT MODIFY */",
            "/**\n * @generated SignedSource<<0>>\n * Do not edit\n */",
            "<!-- DO NOT EDIT - generated by docs.sh -->",
            "<!-- DO NOT EDIT: this page was autogenerated -->",
            "// GENERATED CODE - DO NOT MODIFY BY HAND",
            "// Don't edit this file, it is generated by gen.py",
            "\"\"\"Generated by gen.py.\n\nDo not edit.\n\"\"\"",
            "-- This file was\n-- generated from a.sql.\n-- Changes made here will be lost.\n",
            "// <auto-generated>\n// This code was generated by a tool.\n// Changes to this file will be lost if it is generated again.\n",
            "/*\nThis file is generated. Never edit it.\n*/",
            "package a\n\n// Code generated by gen. DO NOT EDIT.\n",
            "use strict;\n1\n2\n3\n4\n5\n6\n7\n8\n# Generated. Do not edit.\n",
        ] {
            assert!(mark_among(text, false).unwrap().is_some(), "{text}");
        }
        let json = "{\n  \"_comment\": \"This file is generated by gen.py, do not edit\"\n}";
        assert!(mark_among(json, true).unwrap().is_some());
    }

    #[test]
    fn a_header_that_speaks_of_other_files_marks_nothing() {
        for text in [
            "",
            "# Do not edit the order of these lines.\n",
            "# This file was generated once from a template. Edit it as you like.\n",
            "# Writes schema/a.ts. Do not edit that file: it is generated.\n",
            "// Generates src/types.ts.\n// Generated files must not be edited.\n",
            "# Writes types.ts, headed: Code generated by gen.py. DO NOT EDIT.\n",
            "\"\"\"Write types.ts, with this at its top:\n\nCode generated by gen.py. DO NOT EDIT.\n\"\"\"",
            "# This script writes files that are generated. Do not edit them.\n",
            "# Code generated by this script must not be edited.\n",
            "# The generated code goes to out/. Do not edit it there.\n",
            "# Heads each file with \"This file is generated. Do not edit.\"\n",
            "HEADER = \"# Generated by gen.py. Do not edit.\"\n",
            "HEADER = [\n    \"// Code generated by gen. DO NOT EDIT.\",\n]",
            "const HEADER = `\n// Code generated by gen. DO NOT EDIT.\n`",
            "HEADER = \"\"\"\n# Code generated by gen.py. DO NOT EDIT.\n\"\"\"",
            "cat > a.ts <<'EOF'\n// Code generated by gen.sh. DO NOT EDIT.\nEOF",
            "# This file is not generated. Do not change its name.\n",
            "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n# Generated. Do not edit.\n",
        ] {
            assert_eq!(mark_among(text, false).unwrap(), None, "{text}");
        }
    }

    #[test]
    fn the_lines_that_mark_a_file_are_quoted_as_they_stand() {
        let text = "\n# This file is generated by gen.py.\n# Do not edit it.\nx = 1\n";
        assert_eq!(
            mark_among(text, false).unwrap().unwrap(),
            "# This file is generated by gen.py. # Do not edit it."
        );
    }
}
