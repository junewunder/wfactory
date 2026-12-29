use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::PermissionsExt;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::files::Files;
use crate::judge::Index;
use crate::{NotRead, commands, paths, shell};

const SHEBANG: &str = "#!";
const LONGEST_SHOWN: usize = 200;
const LARGEST_READ_FOR_AN_ENTRY_POINT: u64 = 1 << 20;
const OTHER_SCRIPT_ENDINGS: &[&str] = &[
    "bash", "fish", "ksh", "lua", "php", "pl", "sh", "tcl", "zsh",
];

struct Language {
    endings: &'static [&'static str],
    entry_point: LazyLock<Option<Regex>>,
}

static LANGUAGES: [Language; 3] = [
    Language {
        endings: &["py"],
        entry_point: LazyLock::new(|| {
            Regex::new(
                r#"(?m)^if\b[\s(]*(?:__name__\s*==\s*["']__main__["']|["']__main__["']\s*==\s*__name__).*$"#,
            )
            .ok()
        }),
    },
    Language {
        endings: &["cjs", "cts", "js", "mjs", "mts", "ts"],
        entry_point: LazyLock::new(|| {
            Regex::new(
                r"(?m)^if\s*\(.*(?:\brequire\.main\s*===?\s*module\b|\bimport\.meta\.main\b|\bprocess\.argv\[1\]).*$",
            )
            .ok()
        }),
    },
    Language {
        endings: &["rb"],
        entry_point: LazyLock::new(|| {
            Regex::new(
                r"(?m)^if\b[\s(]*(?:__FILE__\s*==\s*\$(?:0|PROGRAM_NAME)|\$(?:0|PROGRAM_NAME)\s*==\s*__FILE__).*$",
            )
            .ok()
        }),
    },
];

static RUNS_ITS_OWN_TESTS: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\b(?:unittest|pytest|absltest|googletest)\.main\(").ok());

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntryPoint {
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StandaloneScript {
    pub file: String,
    pub executable: bool,
    pub shebang: Option<String>,
    pub entry_point: Option<EntryPoint>,
    #[serde(skip)]
    runs_its_own_tests: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Standalone {
    pub scripts: Vec<StandaloneScript>,
    pub not_read: Vec<NotRead>,
}

impl StandaloneScript {
    fn rank(&self) -> impl Ord + use<> {
        let signs = usize::from(self.executable)
            + usize::from(self.shebang.is_some())
            + usize::from(self.entry_point.is_some());
        let depth = self.file.matches('/').count();
        (
            self.runs_its_own_tests,
            Reverse(signs),
            depth,
            self.file.clone(),
        )
    }
}

pub fn read(files: &Files, run_already: &BTreeSet<String>) -> Standalone {
    let mut found = Standalone::default();
    for file in files.names().filter(|file| !run_already.contains(*file)) {
        match script(files, file) {
            Ok(script) => found.scripts.extend(script),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => found.not_read.push(NotRead {
                file: file.to_owned(),
                error: error.to_string(),
            }),
        }
    }
    found.scripts.sort_by_cached_key(StandaloneScript::rank);
    found
}

fn ending(file: &str) -> Option<&str> {
    let (stem, ending) = paths::file_name(file).rsplit_once('.')?;
    (!stem.is_empty()).then_some(ending)
}

fn script(files: &Files, file: &str) -> std::io::Result<Option<StandaloneScript>> {
    let path = files.top().join(file);
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() {
        return Ok(None);
    }
    let executable = metadata.permissions().mode() & 0o111 != 0;
    let ending = ending(file);
    let language = LANGUAGES
        .iter()
        .find(|language| ending.is_some_and(|ending| language.endings.contains(&ending)));
    let may_be_a_script = executable
        || language.is_some()
        || ending.is_none_or(|ending| OTHER_SCRIPT_ENDINGS.contains(&ending));
    if !may_be_a_script {
        return Ok(None);
    }
    let is_read_whole = language.is_some() && metadata.len() <= LARGEST_READ_FOR_AN_ENTRY_POINT;
    let most = if is_read_whole {
        LARGEST_READ_FOR_AN_ENTRY_POINT
    } else {
        LONGEST_SHOWN as u64
    };
    let mut bytes = Vec::new();
    File::open(&path)?.take(most).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let first = text.lines().next().unwrap_or_default();
    let shebang = first.starts_with(SHEBANG).then(|| shown(first));
    let entry_point = language
        .filter(|_| is_read_whole)
        .and_then(|language| language.entry_point.as_ref()?.find(&text));
    if shebang.is_none() && entry_point.is_none() {
        return Ok(None);
    }
    Ok(Some(StandaloneScript {
        file: file.to_owned(),
        executable,
        shebang,
        runs_its_own_tests: entry_point.is_some_and(|entry| {
            let after = &text[entry.start()..];
            RUNS_ITS_OWN_TESTS
                .as_ref()
                .is_some_and(|runs| runs.is_match(after))
        }),
        entry_point: entry_point.map(|entry| EntryPoint {
            line: text[..entry.start()].matches('\n').count() + 1,
            text: shown(entry.as_str()),
        }),
    }))
}

fn shown(line: &str) -> String {
    line.trim_end().chars().take(LONGEST_SHOWN).collect()
}

pub fn run_by_recipes(files: &Files, index: &Index<'_>) -> BTreeSet<String> {
    index
        .entries()
        .iter()
        .flat_map(|entry| {
            let runs = &entry.declared.runs;
            let within = runs.iter().flat_map(|text| shell::substituted(text));
            let texts: Vec<String> = runs.iter().cloned().chain(within).collect();
            let reading = commands::read(&texts, Some(&entry.directory), index);
            run_in(files, &reading)
        })
        .collect()
}

pub fn run_by_words(files: &Files, words: &[String]) -> Vec<String> {
    let reading = commands::read_words(words, Some(paths::TOP), &Index::of(&[]));
    run_in(files, &reading)
}

fn run_in(files: &Files, reading: &commands::Reading) -> Vec<String> {
    let ran = reading.ran.iter();
    ran.filter_map(|ran| {
        let file = commands::file_run_by(&ran.words)?;
        let below = below_a_variable(file);
        let from_the_top = paths::is_from_the_top(file).then_some(file);
        [
            (Some(paths::TOP), from_the_top),
            (ran.directory.as_deref(), Some(file)),
            (ran.directory.as_deref(), below),
            (Some(paths::TOP), below),
        ]
        .into_iter()
        .filter_map(|(from, to)| paths::joined(from?, to?))
        .filter(|path| files.has(path))
        .find_map(|path| files.real(&path))
    })
    .collect()
}

fn below_a_variable(file: &str) -> Option<&str> {
    if file.starts_with(['/', '~']) {
        return None;
    }
    let at = file.rfind(['$', '}', ')'])?;
    let (_, below) = file[at..].split_once('/')?;
    Some(below)
}

#[cfg(test)]
mod tests {
    use super::LANGUAGES;

    #[test]
    fn an_entry_point_is_a_condition_at_the_start_of_a_line() {
        let table = [
            ("py", "import a\nif __name__ == \"__main__\":\n", true),
            ("py", "if '__main__' == __name__: main()", true),
            ("py", "if (__name__ == '__main__'):", true),
            ("py", "# if __name__ == '__main__':", false),
            ("py", "if __name__ == 'tool':", false),
            ("js", "if (require.main === module) main();", true),
            ("mjs", "if (import.meta.main) {", true),
            (
                "ts",
                "if (process.argv[1] === fileURLToPath(import.meta.url)) {",
                true,
            ),
            ("js", "module.exports = main;", false),
            ("rb", "if __FILE__ == $0\n", true),
            ("rb", "if $PROGRAM_NAME == __FILE__", true),
            ("rb", "puts __FILE__", false),
        ];
        for (ending, text, is_one) in table {
            let mut of_it = LANGUAGES
                .iter()
                .filter(|language| language.endings.contains(&ending));
            let language = of_it.next().unwrap();
            let entry_point = language.entry_point.as_ref().unwrap();
            assert_eq!(entry_point.is_match(text), is_one, "{text}");
        }
    }
}
