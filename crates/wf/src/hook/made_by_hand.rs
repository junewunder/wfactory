use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use strum::IntoEnumIterator;

use super::kept::KeptForSession;
use super::{Answer, Call, Event, Handler, Moment, StateDir};
use crate::hand::Hand;
use crate::report::shell::{Simple, pipelines};

pub const NAME: &str = "what wf already has";
pub const HANDLER: Handler = Handler::WithoutStore(tell_the_agent);
const DIR: &str = "made-by-hand";
const RUN_BY_HAND: [&str; 4] = ["systemd-run", "flock", "setsid", "nohup"];
const PROSE: [&str; 3] = ["md", "mdx", "txt"];
const WHAT_TO_DO: &str = "If wf's fits, move to it now, while there is little to undo. If not, tell the person in one sentence what does not fit, and build what is missing as an extension of wf in this repository: a module that takes a Factory and gives it back, registered with `Factory::extends_wf(name, what wf lacks, register)` and free of this project's own names, so that wfactory can take it over. You are told this once.";

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    strum::EnumIter,
    strum::IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
enum Part {
    Hooks,
    Cache,
    Jobs,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Told {
    parts: BTreeSet<(Part, Option<String>)>,
}

impl Part {
    fn is_written_in(self, text: &str) -> bool {
        let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
        match self {
            Part::Hooks => has(&[
                "hookSpecificOutput",
                "permissionDecision",
                "hook_event_name",
                "stop_hook_active",
            ]),
            Part::Cache => {
                has(&HASHES) && names_what_it_keeps(text) && !has(&["wf::Cache", "Cache::open"])
            }
            Part::Jobs => has(&[
                "systemd-run",
                "MemAvailable",
                "fcntl.flock",
                "flock -",
                "lock_exclusive(",
            ]),
        }
    }

    fn is_run_by(self, program: &str) -> bool {
        self == Part::Jobs && RUN_BY_HAND.contains(&program)
    }

    fn says(self) -> &'static str {
        match self {
            Part::Hooks => {
                "This answers an agent app's hooks by hand. wf does that for every app it knows: `Factory::guard` refuses a call before it runs, `Factory::on_hook_where` speaks after an edit or when the agent stops, `Factory::refuses_a_stop_at_most` lets a stop be refused more than once, `Factory::start_line` speaks at a session's start, and `mcp --install` writes the settings. See examples/hook-factory in wfactory."
            }
            Part::Cache => {
                "This keeps results by hand under a hash of their inputs. `wf::Cache` hashes the inputs it is given, lets one process build while the others wait, survives a kill, clears what is old, and `cache why` says why a result was made again. A command of the harness can keep what a program outside it makes. See examples/cache-factory in wfactory. For many small results, such as one for each function or file, `Cache::get_or_build_each` makes only those whose item changed. A crate that does not depend on wf has the same call in `kept_results::Results`."
            }
            Part::Jobs => {
                "This locks, limits or detaches heavy work by hand. A wf job has a memory limit, waits for room beside everything else on this machine, takes a slot where only so many may run, and outlives the session: `job start --help` for one command, `Factory::operator_job` for one the repository keeps, and `slots` and `memory_needed` in its `Run`."
            }
        }
    }
}

const HASHES: [&str; 8] = [
    "Sha256",
    "Sha1",
    "sha1_hex",
    "sha256(",
    "blake3",
    "DefaultHasher",
    "hashlib.",
    "createHash(",
];
const KEEPING: [&str; 6] = ["cache", "cached", "caches", "kept", "stamp", "memo"];
const DEFINES: [&str; 7] = ["fn", "def", "struct", "class", "const", "mod", "function"];

fn names_what_it_keeps(text: &str) -> bool {
    let keeps = |name: &str| {
        words_in(name)
            .iter()
            .any(|word| KEEPING.contains(&word.as_str()))
    };
    text.lines().any(|line| {
        let mut words = line
            .split(|letter: char| !letter.is_alphanumeric() && letter != '_')
            .filter(|word| !word.is_empty())
            .skip_while(|word| !DEFINES.contains(word));
        words.next().is_some() && words.next().is_some_and(keeps)
    }) || text.contains("cache/")
        || text.contains("\"cache\"")
}

fn words_in(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    for letter in name.chars() {
        if letter == '_' || letter.is_uppercase() {
            words.push(String::new());
        }
        if letter != '_'
            && let Some(word) = words.last_mut()
        {
            word.extend(letter.to_lowercase());
        }
    }
    words
}

fn is_prose(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| PROSE.contains(&extension))
}

fn made_by(event: &Event) -> Vec<Part> {
    let Moment::AfterTool { call, .. } = &event.moment else {
        return Vec::new();
    };
    let (written, ran) = match event.app.shell_command(call) {
        Some(command) => in_the_shell(command),
        None => (written_by_a_tool(event, call), Vec::new()),
    };
    Part::iter()
        .filter(|part| {
            written.iter().any(|text| part.is_written_in(text))
                || ran.iter().any(|program| part.is_run_by(program))
        })
        .collect()
}

fn written_by_a_tool(event: &Event, call: &Call) -> Vec<String> {
    let files = event.app.edited_files(call);
    if files.iter().all(|file| is_prose(file)) {
        return Vec::new();
    }
    event.app.written_text(call)
}

fn in_the_shell(command: &str) -> (Vec<String>, Vec<String>) {
    let is_worth_parsing =
        command.contains("<<") || RUN_BY_HAND.iter().any(|program| command.contains(program));
    if !is_worth_parsing {
        return Default::default();
    }
    let commands: Vec<Simple> = pipelines(command)
        .into_iter()
        .flat_map(|pipeline| pipeline.commands)
        .collect();
    let written = commands
        .iter()
        .filter(|simple| !simple.redirects_to().any(is_prose))
        .filter_map(Simple::code_in_its_heredoc)
        .map(str::to_owned)
        .collect();
    let ran = commands
        .iter()
        .filter_map(|simple| {
            let program = Path::new(*simple.program_and_arguments().first()?);
            Some(program.file_name()?.to_str()?.to_owned())
        })
        .collect();
    (written, ran)
}

pub fn concerns(event: &Event, _: &StateDir) -> bool {
    !event.session.is_empty() && !made_by(event).is_empty()
}

fn tell_the_agent(event: &Event, hand: &Hand<'_, ()>) -> anyhow::Result<Answer> {
    let made = made_by(event);
    let kept = KeptForSession::in_folder(hand.state_dir(), DIR, &event.session);
    let _locked = kept.lock()?;
    let mut told: Told = kept.read()?;
    let new: Vec<&str> = made
        .into_iter()
        .filter(|part| told.parts.insert((*part, event.subagent.clone())))
        .map(Part::says)
        .collect();
    if new.is_empty() {
        return Ok(Answer::Nothing);
    }
    kept.write(&told, hand.now())?;
    Ok(Answer::ForAgent(format!(
        "{}\n{WHAT_TO_DO}",
        new.join("\n")
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEPT_BY_HAND: &str = "fn kept(dir: &Path, text: &str) -> Option<String> {\n    fs::read_to_string(dir.join(sha1_hex(text))).ok()\n}";

    fn parts(text: &str) -> Vec<Part> {
        Part::iter()
            .filter(|part| part.is_written_in(text))
            .collect()
    }

    #[test]
    fn code_that_does_what_a_part_of_wf_does_is_told_from_code_that_only_comes_near() {
        for (text, made) in [
            (KEPT_BY_HAND, Some(Part::Cache)),
            (
                "def cached(path, key, produce):\n    name = hashlib.sha256(key).hexdigest()",
                Some(Part::Cache),
            ),
            (
                "struct VerdictCache;\nlet key = blake3::hash(text);",
                Some(Part::Cache),
            ),
            ("let digest = Sha256::digest(&download);", None),
            (
                "fn cached(&self) -> Option<&Font> { self.font.as_ref() }",
                None,
            ),
            (
                "fn cached() {\n    let cache = wf::Cache::open(dir)?;\n    Sha256::digest(x)\n}",
                None,
            ),
            (
                "json!({\"hookSpecificOutput\": {\"permissionDecision\": \"deny\"}})",
                Some(Part::Hooks),
            ),
            (
                "Command::new(\"systemd-run\").args([\"--user\", \"--scope\"])",
                Some(Part::Jobs),
            ),
            (
                "text.lines().find(|line| line.starts_with(\"MemAvailable\"))",
                Some(Part::Jobs),
            ),
            ("fn main() {}", None),
        ] {
            assert_eq!(parts(text), Vec::from_iter(made), "{text}");
        }
    }

    #[test]
    fn a_shell_command_is_judged_by_what_it_runs_and_the_code_it_writes_not_by_what_it_reads() {
        let made = |command: &str| {
            let (written, ran) = in_the_shell(command);
            Part::iter().find(|part| {
                written.iter().any(|text| part.is_written_in(text))
                    || ran.iter().any(|program| part.is_run_by(program))
            })
        };
        let writes = |file: &str| format!("cat > {file} <<'EOF'\n{KEPT_BY_HAND}\nEOF");
        assert_eq!(made(&writes("src/kept.rs")), Some(Part::Cache));
        assert_eq!(made(&writes("docs/kept.md")), None);
        assert_eq!(
            made("cd x && systemd-run --user --scope -p MemoryMax=8G cargo test"),
            Some(Part::Jobs)
        );
        assert_eq!(made("nohup ./lift.sh > lift.log 2>&1 &"), Some(Part::Jobs));
        assert_eq!(made("rg 'systemd-run|flock' justfile"), None);
        assert_eq!(made("git log -S systemd-run"), None);
    }
}
