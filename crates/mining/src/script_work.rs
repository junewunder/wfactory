use std::sync::LazyLock;

use regex::Regex;
use wf::report::shell::{InlineScript, normalize_code};

use crate::everyday::is_everyday_command;

pub(crate) const CHANGES_FILES: &str = "a script that changes files";

const SIGNS: [(&str, &[&str]); 6] = [
    ("queries SQLite", &["sqlite3", "better-sqlite"]),
    (
        "reads agent transcripts",
        &[
            ".claude/projects",
            ".codex/sessions",
            "tool_use",
            "tool_result",
        ],
    ),
    (
        "asks a server",
        &["urllib", "requests.get(", "http.client", "fetch("],
    ),
    (
        "measures time or memory",
        &["perf_counter", "getrusage", "/proc/", "process.hrtime"],
    ),
    ("sleeps", &["time.sleep(", "setTimeout("]),
    ("reads JSON", &["json.load", "JSON.parse("]),
];

static STARTS_A_PROGRAM: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r#"\b(?:run|Popen|call|check_call|check_output|getoutput|system|execSync|spawnSync|execFileSync)\(\s*\[?\s*f?["']([^"'\s]+)(?:["']\s*,\s*\[?\s*["']|\s+)?([a-z][a-z0-9-]*)?"#,
    )
    .ok()
});

pub(crate) fn work_of(script: &InlineScript, changes_files: bool) -> Vec<String> {
    let mut work: Vec<String> = programs_started(&script.code)
        .into_iter()
        .map(|program| format!("a script that runs {program}"))
        .collect();
    work.extend(
        SIGNS
            .iter()
            .filter(|(_, signs)| signs.iter().any(|sign| script.code.contains(sign)))
            .map(|(does, _)| format!("a script that {does}")),
    );
    if work.is_empty() {
        work.push(if changes_files {
            String::from(CHANGES_FILES)
        } else {
            format!(
                "{}: {}",
                script.interpreter,
                normalize_code(&script.code, &script.interpreter)
            )
        });
    }
    work
}

fn programs_started(code: &str) -> Vec<String> {
    STARTS_A_PROGRAM
        .iter()
        .flat_map(|starts| starts.captures_iter(code))
        .filter_map(|found| {
            let program = found.get(1)?.as_str().rsplit('/').next()?;
            let named = program.starts_with(|c: char| c.is_ascii_alphabetic());
            let sub = found.get(2).map(|sub| format!(" {}", sub.as_str()));
            named.then(|| format!("{program}{}", sub.unwrap_or_default()))
        })
        .filter(|command| !is_everyday_command(command))
        .collect()
}

#[cfg(test)]
mod tests {
    use wf::report::shell::InlineScript;

    use super::{CHANGES_FILES, work_of};

    fn work(code: &str, changes_files: bool) -> Vec<String> {
        let script = InlineScript {
            interpreter: String::from("python"),
            code: code.to_owned(),
        };
        work_of(&script, changes_files)
    }

    #[test]
    fn unlike_scripts_that_do_the_same_work_get_the_same_words() {
        let one = "import sqlite3\nfor row in sqlite3.connect('a').execute('select 1'): print(row)";
        let other = "import sqlite3 as s\nprint(s.connect('b').execute('select 2').fetchall())";
        assert_eq!(work(one, false), ["a script that queries SQLite"]);
        assert_eq!(work(one, false), work(other, true));
    }

    #[test]
    fn a_script_names_each_program_it_starts_but_the_everyday_ones() {
        assert_eq!(
            work(
                "subprocess.run(['cargo', 'test', '-p', 'x'])\nsp.check_output('gh api repos', shell=True)\nsubprocess.run([\"git\", \"show\", rev])\nsubprocess.run([exe])",
                true
            ),
            ["a script that runs cargo test", "a script that runs gh api"]
        );
    }

    #[test]
    fn a_script_that_only_edits_says_so_and_one_nobody_can_name_keeps_its_code() {
        let edits = "p='a'; s=open(p).read()\nopen(p,'w').write(s.replace('a','b'))";
        assert_eq!(work(edits, true), [CHANGES_FILES]);
        assert_eq!(work("print(1)", false), ["python: print(<n>)"]);
    }
}
