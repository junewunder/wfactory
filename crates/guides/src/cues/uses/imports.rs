use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Rust,
    JavaScript,
    Python,
}

type Pattern = LazyLock<Option<Regex>>;

static RUST_USE: Pattern =
    LazyLock::new(|| Regex::new(r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)?use\s+(.*)$").ok());
static RUST_EXTERN: Pattern = LazyLock::new(|| {
    Regex::new(r"^\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\s*\([^)]*\))?\s+)?extern\s+crate\s+(?:r#)?(\w+)")
        .ok()
});
static RUST_MODULE: Pattern =
    LazyLock::new(|| Regex::new(r"^\s*(?:pub(?:\s*\([^)]*\))?\s+)?mod\s+(?:r#)?(\w+)\s*[;{]").ok());
static SCRIPT_FROM: Pattern = LazyLock::new(|| {
    Regex::new(
        r#"(?:^|;)\s*(?:(?:import|export)\b[\w$\s{},*]*|[\w$\s,]*\}\s*|\*\s*as\s+[\w$]+\s+)?\bfrom\s*["']([^"']+)["']"#,
    )
    .ok()
});
static SCRIPT_BARE: Pattern =
    LazyLock::new(|| Regex::new(r#"(?:^|;)\s*import\s*["']([^"']+)["']"#).ok());
static SCRIPT_CALL: Pattern = LazyLock::new(|| {
    Regex::new(
        r#"(?:^|[^\w$.])(?:import|require)\s*\(\s*(?:/\*.*?\*/\s*)?["'`]([^"'`]+)["'`]\s*[,)]"#,
    )
    .ok()
});
static PYTHON_FROM: Pattern =
    LazyLock::new(|| Regex::new(r"^\s*from\s+(\w+)(?:\.\w+)*\s+import\b").ok());
static PYTHON_IMPORT: Pattern = LazyLock::new(|| Regex::new(r"^\s*import\s+(\w.*)$").ok());

impl Language {
    pub fn of(file: &Path) -> Option<Language> {
        match file.extension().and_then(OsStr::to_str)? {
            "rs" => Some(Language::Rust),
            "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => {
                Some(Language::JavaScript)
            }
            "py" | "pyi" => Some(Language::Python),
            _ => None,
        }
    }

    pub fn same_name(self, name: &str) -> String {
        match self {
            Language::Rust => name.replace('-', "_"),
            Language::JavaScript => name.to_owned(),
            Language::Python => name
                .to_lowercase()
                .split(['-', '_', '.'])
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("-"),
        }
    }

    pub fn imported_in(self, text: &str) -> BTreeSet<String> {
        let names = match self {
            Language::Rust => in_rust(text),
            Language::JavaScript => in_a_script(text),
            Language::Python => in_python(text),
        };
        names.iter().map(|name| self.same_name(name)).collect()
    }
}

fn found<'t>(pattern: &Pattern, line: &'t str) -> Vec<&'t str> {
    let Some(pattern) = pattern.as_ref() else {
        return Vec::new();
    };
    pattern
        .captures_iter(line)
        .filter_map(|found| Some(found.get(1)?.as_str()))
        .collect()
}

fn outside_comments(text: &str) -> impl Iterator<Item = &str> {
    let mut in_a_comment = false;
    text.lines().filter(move |line| {
        let line = line.trim();
        let begins = !in_a_comment && line.starts_with("/*");
        let is_comment = in_a_comment || begins || line.starts_with("//");
        if in_a_comment || begins {
            in_a_comment = !line.contains("*/");
        }
        !is_comment
    })
}

fn in_rust(text: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut modules = Vec::new();
    let mut lines = outside_comments(text);
    while let Some(line) = lines.next() {
        names.extend(found(&RUST_EXTERN, line).into_iter().map(str::to_owned));
        modules.extend(found(&RUST_MODULE, line));
        let Some(first) = found(&RUST_USE, line).pop() else {
            continue;
        };
        let mut statement = first.to_owned();
        if first.trim_start_matches(':').starts_with('{') {
            while !statement.contains(';')
                && let Some(line) = lines.next()
            {
                statement.push(' ');
                statement.push_str(line);
            }
        }
        names.extend(roots_of(&statement));
    }
    names.retain(|name| !modules.contains(&name.as_str()));
    names
}

fn roots_of(statement: &str) -> Vec<String> {
    let statement = statement.split(';').next().unwrap_or_default();
    let root = |path: &str| {
        let path = path.trim().trim_start_matches("::");
        let path = path.strip_prefix("r#").unwrap_or(path);
        let root: String = path
            .chars()
            .take_while(|it| it.is_alphanumeric() || *it == '_')
            .collect();
        (!root.is_empty()).then_some(root)
    };
    let Some(group) = statement.trim().trim_start_matches("::").strip_prefix('{') else {
        return root(statement).into_iter().collect();
    };
    let mut depth = 0_usize;
    group
        .split(|it: char| {
            match it {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
            it == ',' && depth == 0
        })
        .filter_map(root)
        .collect()
}

fn in_a_script(text: &str) -> Vec<String> {
    let patterns = [&SCRIPT_FROM, &SCRIPT_BARE, &SCRIPT_CALL];
    outside_comments(text)
        .flat_map(|line| patterns.map(|pattern| found(pattern, line)))
        .flatten()
        .filter_map(package_of)
        .collect()
}

fn package_of(specifier: &str) -> Option<String> {
    if specifier.starts_with(['.', '/', '#']) {
        return None;
    }
    let parts = if specifier.starts_with('@') { 2 } else { 1 };
    let named: Vec<&str> = specifier.split('/').take(parts).collect();
    Some(named.join("/"))
}

fn in_python(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for statement in text.lines().flat_map(|line| line.split(';')) {
        let statement = statement.split('#').next().unwrap_or_default();
        names.extend(
            found(&PYTHON_FROM, statement)
                .into_iter()
                .map(str::to_owned),
        );
        for modules in found(&PYTHON_IMPORT, statement) {
            let modules = modules.split(',').filter_map(|module| {
                let mut words = module.split_whitespace();
                let first = words.next()?;
                let is_an_import = matches!(
                    (words.next(), words.next(), words.next()),
                    (None, ..) | (Some("as"), Some(_), None)
                );
                is_an_import.then(|| first.split('.').next().unwrap_or(first).to_owned())
            });
            names.extend(modules);
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn imports(language: Language, text: &str) -> Vec<String> {
        language.imported_in(text).into_iter().collect()
    }

    #[test]
    fn a_script_imports_the_package_a_specifier_begins_with() {
        for line in [
            "import { x } from \"streams/core\"",
            "import x, { type Y as Z } from 'streams';",
            "import * as s from \"streams\"",
            "import type { X } from \"streams\"",
            "import \"streams/polyfill\"",
            "export * from \"streams\"",
            "const s = require(\"streams\");",
            "import s = require('streams')",
            "const { x } = await import(/* name */ `streams`);",
            "import a from \"./a\"; import s from \"streams\"",
            "import {\n  x,\n  y,\n} from \"streams\"",
            "import x\n  from \"streams\"",
            "/* a\n   comment */\nimport \"streams\"",
        ] {
            assert_eq!(imports(Language::JavaScript, line), ["streams"], "{line}");
        }
        assert_eq!(
            imports(Language::JavaScript, "import x from \"@s/n/deep\""),
            ["@s/n"]
        );
        assert_eq!(
            imports(Language::JavaScript, "import x from \"streams-utils\""),
            ["streams-utils"]
        );
        for line in [
            "import x from \"./streams\"",
            "import x from \"../streams/core\"",
            "// import x from \"streams\"",
            "/**\n * import x from \"streams\"\n */",
            "const name = \"streams\"",
            "say('from \"streams\"')",
            "Array.from(\"streams\")",
            "loader.require(\"streams\")",
        ] {
            assert_eq!(imports(Language::JavaScript, line), [""; 0], "{line}");
        }
    }

    #[test]
    fn a_rust_file_imports_the_crates_its_use_lines_begin_with() {
        for text in [
            "use byte_streams::Read;",
            "use byte_streams;",
            "use ::byte_streams::{Read, Write};",
            "    pub(crate) use byte_streams as s;",
            "#[macro_use] extern crate byte_streams;",
            "use byte_streams::{\n    Read,\n    other::Write,\n};",
        ] {
            assert_eq!(imports(Language::Rust, text), ["byte_streams"], "{text}");
        }
        assert_eq!(
            imports(
                Language::Rust,
                "use {\n    byte_streams::{Read, Write},\n    other::X,\n};\nuse third::Y;"
            ),
            ["byte_streams", "other", "third"]
        );
        for text in [
            "mod byte_streams;\nuse byte_streams::Read;",
            "// use byte_streams::Read;",
            "let byte_streams = 1;",
        ] {
            assert_eq!(imports(Language::Rust, text), [""; 0], "{text}");
        }
    }

    #[test]
    fn a_python_file_imports_the_packages_its_modules_are_in() {
        for text in [
            "import byte_streams",
            "import byte_streams.core as c  # why",
            "    from byte_streams.core import (",
            "x = 1; import byte_streams",
        ] {
            assert_eq!(imports(Language::Python, text), ["byte-streams"], "{text}");
        }
        assert_eq!(imports(Language::Python, "import a.b, c as d"), ["a", "c"]);
        for text in [
            "from . import byte_streams",
            "from .byte_streams import x",
            "# import byte_streams",
            "import byte streams of any kind",
        ] {
            assert_eq!(imports(Language::Python, text), [""; 0], "{text}");
        }
    }
}
