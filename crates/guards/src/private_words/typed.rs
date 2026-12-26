use std::path::{Path, PathBuf};

use wf::guard::where_it_is_or_would_be;
use wf::report::shell::git::with_home;
use wf::report::shell::{RanIn, with_escapes_undone};

use super::put_in::Language;
use crate::git_words::subcommand;
use crate::sent_out::{Call, LINKS, Moment, SHOWS_A_FILE, text_it_writes};

const WRITES_NO_TEXT_OF_ITS_OWN: [&str; 33] = [
    ":", "[", "[[", "basename", "cd", "chmod", "date", "dirname", "exit", "export", "false", "for",
    "mkdir", "mktemp", "popd", "pushd", "read", "return", "rm", "rmdir", "select", "seq", "set",
    "shift", "sleep", "test", "touch", "true", "trap", "unlink", "unset", "wait", "wc",
];
const PASSES_ON_WHAT_IT_READS: [&str; 16] = [
    "cut", "egrep", "expand", "fgrep", "fmt", "fold", "grep", "paste", "rev", "rg", "sort", "tac",
    "tr", "uniq", "head", "tail",
];
const RUNS_WHAT_IT_IS_GIVEN: [&str; 6] = ["bash", "dash", "eval", "ksh", "sh", "zsh"];
const GIVES_A_SHELL_ITS_SCRIPT: char = 'c';
const TEE: &str = "tee";
const PRINTF: &str = "printf";
const FILLED_IN: &str = "%s";
const LEAVES_ITS_WORK_IN_ANOTHER_FILE: &str = "apply";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Written {
    pub texts: Vec<String>,
    pub not_read: Vec<String>,
}

pub fn written_by_the_call(by: &RanIn, sent: Option<&Path>, call: &Call) -> Written {
    let writes_it: Vec<usize> = match sent {
        Some(sent) => {
            let naming: Vec<usize> = (0..call.ran.len())
                .filter(|nth| may_write_into(&call.ran[*nth], sent))
                .collect();
            if naming.is_empty() {
                (0..call.ran.len())
                    .filter(|nth| !is_one_of(&call.ran[*nth], &["git", "gh"]))
                    .collect()
            } else {
                naming
            }
        }
        None => call
            .ran
            .iter()
            .position(|found| std::ptr::eq(found, by))
            .and_then(|sends| feeds(call, sends))
            .into_iter()
            .collect(),
    };
    let mut taken: Vec<usize> = (0..call.ran.len())
        .filter(|nth| text_it_writes(&call.ran[*nth]).is_some())
        .collect();
    for writes in writes_it {
        let mut next = Some(writes);
        while let Some(nth) = next {
            taken.push(nth);
            next = feeds(call, nth);
        }
    }
    with_what_they_substitute(&mut taken, call);
    let mut written = Written::default();
    for nth in taken {
        written.takes(&call.ran[nth], sent, call);
    }
    if call.moment != Moment::BeforeItRuns && sent.is_some() {
        written.not_read.clear();
    }
    written
}

pub fn written_by_substitutions(by: &RanIn, typed: &str, call: &Call) -> Written {
    let mut taken = within(&by.substitutes, typed, call);
    taken.sort_unstable();
    taken.dedup();
    let mut written = Written::default();
    for nth in taken {
        written.takes(&call.ran[nth], None, call);
    }
    written
}

pub fn without_commands(typed: &str, substitutes: &[String]) -> String {
    let mut scripts: Vec<&String> = substitutes.iter().collect();
    scripts.sort_by_key(|script| std::cmp::Reverse(script.len()));
    scripts
        .into_iter()
        .flat_map(as_substituted)
        .fold(typed.to_owned(), |text, whole| {
            let line_ends = "\n".repeat(whole.matches('\n').count());
            text.replace(&whole, &format!("{line_ends} "))
        })
}

fn as_substituted(script: &String) -> [String; 2] {
    [format!("$({script})"), format!("`{script}`")]
}

fn is_one_of(found: &RanIn, programs: &[&str]) -> bool {
    programs.contains(&found.ran.program.as_str())
}

fn within(substitutes: &[String], typed: &str, call: &Call) -> Vec<usize> {
    let run: Vec<&String> = substitutes
        .iter()
        .filter(|script| {
            as_substituted(script)
                .iter()
                .any(|whole| typed.contains(whole))
        })
        .collect();
    (0..call.ran.len())
        .filter(|nth| {
            let around = &call.ran[*nth].within_substitutions;
            run.iter().any(|script| around.contains(script))
        })
        .collect()
}

fn with_what_they_substitute(taken: &mut Vec<usize>, call: &Call) {
    let mut more = Vec::new();
    for nth in taken.iter() {
        let found = &call.ran[*nth];
        for word in found.ran.args.iter().chain(&found.given_on_its_input) {
            more.extend(within(&found.substitutes, word, call));
        }
    }
    taken.extend(more);
    taken.sort_unstable();
    taken.dedup();
}

fn feeds(call: &Call, nth: usize) -> Option<usize> {
    let fed = call.ran.get(nth).filter(|found| found.is_fed_by_a_pipe)?;
    call.ran[..nth]
        .iter()
        .rposition(|before| before.within_substitutions == fed.within_substitutions)
}

fn there(found: &RanIn, named: &str) -> Option<PathBuf> {
    let named = with_home(&[named.to_owned()], std::env::home_dir().as_deref()).concat();
    let file = found.folder.as_ref()?.join(named);
    let file = file.canonicalize().unwrap_or(file);
    Some(where_it_is_or_would_be(&file))
}

fn may_write_into(found: &RanIn, sent: &Path) -> bool {
    let is_sent = |named: &String| there(found, named).as_deref() == Some(sent);
    if found.redirected_into.iter().any(is_sent) {
        return true;
    }
    let args: Vec<&str> = found.ran.args.iter().map(String::as_str).collect();
    let only_reads_here = wf::report::shell::only_reads(&found.ran.program, &args);
    let only_moves_what_git_holds = is_one_of(found, &["git"])
        && subcommand(&found.ran.args)
            .is_none_or(|(name, _)| name != LEAVES_ITS_WORK_IN_ANOTHER_FILE);
    if only_reads_here || only_moves_what_git_holds || is_one_of(found, &["gh"]) {
        return false;
    }
    let name = sent.file_name().unwrap_or_default().to_string_lossy();
    found.ran.paths_named.iter().any(is_sent)
        || found.ran.args.iter().any(|arg| arg.contains(&*name))
        || found
            .ran
            .code
            .as_ref()
            .is_some_and(|code| code.code.contains(&*name))
}

fn reads_another_file(found: &RanIn, named: &[String], sent: Option<&Path>, call: &Call) -> bool {
    let mut files = named.iter().chain(&found.ran.read_from);
    files.any(|named| {
        there(found, named).is_some_and(|file| {
            sent != Some(file.as_path()) && (file.is_file() || call.writes(&file))
        })
    })
}

impl Written {
    fn takes(&mut self, found: &RanIn, sent: Option<&Path>, call: &Call) {
        let program = found.ran.program.as_str();
        let mut texts = Vec::new();
        let mut is_read = true;
        let mut files: Option<Vec<String>> = Some(Vec::new());
        if let Some(text) = text_it_writes(found) {
            texts.push(text);
            if let Some((format, values)) = found.ran.args.split_first()
                && program == PRINTF
                && format.replace(FILLED_IN, "").contains('%')
            {
                texts.extend(values.iter().map(|value| with_escapes_undone(value)));
            }
        } else if let Some(language) = Language::of(program) {
            let read = language.flags().read(&found.ran.args);
            let mut operands = read.operands;
            let mut scripts: Vec<String> = read.texts.into_iter().map(|(_, text)| text).collect();
            is_read = read.files.is_empty();
            if scripts.is_empty() && is_read && !operands.is_empty() {
                scripts.push(operands.remove(0));
                is_read = language != Language::Perl;
            }
            let mut put_in = language.put_in_by(&scripts.join("\n"));
            if language == Language::Awk {
                put_in.takes_awk_assignments(&read.others);
            }
            is_read &= put_in.is_understood;
            texts.push(put_in.text);
            texts.extend(found.given_on_its_input.clone());
            files = Some(operands);
        } else if is_one_of(found, &SHOWS_A_FILE) || is_one_of(found, &PASSES_ON_WHAT_IT_READS) {
            texts.extend(found.given_on_its_input.clone());
            files = Some(found.ran.paths_named.clone());
        } else if program == LINKS {
            let is_another = |arg: &&String| there(found, arg).as_deref() != sent;
            texts.extend(found.ran.args.iter().filter(is_another).cloned());
        } else {
            is_read = is_one_of(found, &WRITES_NO_TEXT_OF_ITS_OWN)
                || program == TEE
                || (is_one_of(found, &RUNS_WHAT_IT_IS_GIVEN) && is_given_its_script(found));
            files = None;
        }
        let is_shown_elsewhere = sent.is_none() && is_one_of(found, &SHOWS_A_FILE);
        let takes_more = !is_shown_elsewhere
            && files.is_some_and(|files| reads_another_file(found, &files, sent, call));
        if !is_read || takes_more {
            let why = format!("what {program} writes is known only when it runs");
            if !self.not_read.contains(&why) {
                self.not_read.push(why);
            }
        }
        let texts = texts
            .iter()
            .map(|text| without_commands(text, &found.substitutes));
        self.texts.extend(texts);
    }
}

fn is_given_its_script(found: &RanIn) -> bool {
    found.ran.program == "eval"
        || found.given_on_its_input.is_some()
        || found.ran.args.iter().any(|arg| {
            arg.starts_with('-') && !arg.starts_with("--") && arg.contains(GIVES_A_SHELL_ITS_SCRIPT)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_substitutions_that_run_are_left_out() {
        for (typed, runs, left) in [
            ("a $(cat /b/c) d", &["cat /b/c"][..], "a   d"),
            ("a `cat /b/c` d", &["cat /b/c"], "a   d"),
            ("$(cat $(ls /b)) d", &["cat $(ls /b)", "ls /b"], "  d"),
            ("$(cat \\\n/b)c", &["cat \\\n/b"], "\n c"),
            ("Run $(ls /b) or `ls /b`", &[], "Run $(ls /b) or `ls /b`"),
            ("costs $(5 on $(ls /b)", &["ls /b"], "costs $(5 on  "),
        ] {
            let runs: Vec<String> = runs.iter().map(|script| (*script).to_owned()).collect();
            assert_eq!(without_commands(typed, &runs), left, "{typed}");
        }
    }
}
