mod declaration;
mod fixture;
mod given;
mod sources;
mod started_by;
mod trying;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use lane::ToolAnswer;
use os::{EndWithInput, How, KeptOutput, RunsWithInput, WithInput};
use serde_json::Value;

pub(crate) use self::declaration::Declaration;
pub(crate) use self::sources::{DeclaredIn, Sources, ToolsOfAFile, is_declared_as};
use self::sources::{declared_by, left_out_of_the_file};
pub(crate) use self::started_by::StartedBy;
pub(crate) use self::trying::try_tools;
use crate::kept_answers::DeclaredScript;
use crate::mcp::{Checkout, SessionTool, ToolFn, tool_refused_beside};

const DECLARATION: &str = "toml";
const STDERR_KEPT_BYTES: usize = 4 * 1024;
const MAY_BE_RUN: u32 = 0o111;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LeftOut {
    pub(crate) tool: Option<String>,
    pub(crate) file: PathBuf,
    pub(crate) line: Option<usize>,
    pub(crate) why: String,
}

impl LeftOut {
    pub(crate) fn place(&self) -> String {
        let file = self.file.display();
        self.line
            .map_or_else(|| file.to_string(), |line| format!("{file}:{line}"))
    }
}

impl std::fmt::Display for LeftOut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.place(), self.why)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ScriptTool {
    pub(crate) name: String,
    pub(crate) declared: Declaration,
    pub(crate) started_by: StartedBy,
    pub(crate) runs: RunsWithInput,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refused {
    ByTheDeclaration(String),
    ByTheScript(String),
    WithoutAnEndOfItsOwn(String),
}

impl Refused {
    fn into_words(self) -> String {
        match self {
            Refused::ByTheDeclaration(words)
            | Refused::ByTheScript(words)
            | Refused::WithoutAnEndOfItsOwn(words) => words,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct ScriptTools {
    pub(crate) scripts: Vec<ScriptTool>,
    pub(crate) tools: Vec<SessionTool>,
    pub(crate) left_out: Vec<LeftOut>,
}

impl ScriptTools {
    pub(crate) fn of(
        sources: &Sources,
        checkout: &Path,
        beside: &[SessionTool],
        runs: &RunsWithInput,
    ) -> ScriptTools {
        let mut found = ScriptTools {
            left_out: sources
                .files
                .iter()
                .flat_map(ToolsOfAFile::left_out)
                .collect(),
            ..ScriptTools::default()
        };
        let mut in_folders = Vec::new();
        for folder in &sources.folders {
            match files_in(&checkout.join(folder)) {
                Ok(files) => in_folders.push((folder, files)),
                Err(error) => found.left_out.push(LeftOut {
                    tool: None,
                    file: folder.clone(),
                    line: None,
                    why: format!(
                        "this folder, given to script_tools or to tools in {}, cannot be read: {error}",
                        harness_file::FILE
                    ),
                }),
            }
        }
        let declarations: Vec<Declared<'_>> = in_folders
            .iter()
            .flat_map(|(folder, files)| {
                let declarations = files.iter().filter(|file| is_a_declaration(file));
                declarations.map(|at| Declared {
                    name: name_of(at),
                    shown: folder.join(at.file_name().unwrap_or_default()),
                    at,
                    files,
                })
            })
            .collect();
        for of_a_file in &sources.files {
            for tool in &of_a_file.tools {
                if declarations.iter().all(|other| other.name != tool.name) {
                    let earlier = found.earlier(beside);
                    let read = tool_in_the_file(tool, &of_a_file.file, checkout, &earlier, runs);
                    found.add(read);
                }
            }
        }
        for declared in &declarations {
            let read = match sources.place_of(&declared.name) {
                Some((file, line)) => Err(left_out_of_the_file(
                    file,
                    &declared.name,
                    line,
                    &format!(
                        "{} declares a tool of this name too, so neither is served: rename one of the two",
                        declared.shown.display()
                    ),
                )),
                None => tool_of(declared.at, declared.files, &found.earlier(beside), runs).map_err(
                    |why| LeftOut {
                        tool: Some(declared.name.clone()),
                        file: declared.shown.clone(),
                        line: None,
                        why,
                    },
                ),
            };
            found.add(read);
        }
        found
    }

    fn earlier<'t>(&'t self, beside: &'t [SessionTool]) -> Vec<&'t SessionTool> {
        beside.iter().chain(&self.tools).collect()
    }

    fn add(&mut self, read: Result<(ScriptTool, SessionTool), LeftOut>) {
        match read {
            Ok((script, tool)) => {
                self.scripts.push(script);
                self.tools.push(tool);
            }
            Err(left_out) => self.left_out.push(left_out),
        }
    }
}

struct Declared<'a> {
    name: String,
    shown: PathBuf,
    at: &'a Path,
    files: &'a [PathBuf],
}

impl SessionTool {
    pub(crate) fn of_a_script(script: ScriptTool, declared_in: DeclaredIn) -> SessionTool {
        let kept_for = DeclaredScript {
            started_by: script.started_by.clone(),
            declared_in,
            declared: script.declared.clone(),
        };
        let tool = SessionTool {
            name: script.name.clone(),
            description: script.declared.description.clone(),
            input_schema: script.declared.schema(),
            call: ToolFn::with_data(move |checkout: &Checkout<'_>, arguments| {
                script
                    .answer(checkout.root, &BTreeMap::new(), arguments)
                    .map(ToolAnswer::from)
                    .map_err(Refused::into_words)
            }),
        };
        tool.script_reads(kept_for)
    }
}

fn files_in(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files = std::fs::read_dir(folder)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<PathBuf>>>()?;
    files.sort();
    Ok(files)
}

fn is_a_declaration(file: &Path) -> bool {
    file.extension() == Some(OsStr::new(DECLARATION))
}

pub(crate) fn tool_declared_in(file: &Path) -> Option<String> {
    is_a_declaration(file).then(|| name_of(file))
}

fn name_of(declared_in: &Path) -> String {
    let stem = declared_in.file_stem().unwrap_or_default();
    stem.to_string_lossy().into_owned()
}

fn tool_of(
    declared_in: &Path,
    files: &[PathBuf],
    earlier: &[&SessionTool],
    runs: &RunsWithInput,
) -> Result<(ScriptTool, SessionTool), String> {
    let text = std::fs::read_to_string(declared_in)
        .map_err(|error| format!("it cannot be read: {error}"))?;
    let declared = Declaration::parse(&text)?;
    let script = ScriptTool {
        name: name_of(declared_in),
        declared,
        started_by: StartedBy::Script(script_beside(declared_in, files)?),
        runs: runs.clone(),
    };
    served(script, DeclaredIn::Beside(declared_in.to_owned()), earlier)
}

fn tool_in_the_file(
    tool: &harness_file::Tool,
    file: &Path,
    checkout: &Path,
    earlier: &[&SessionTool],
    runs: &RunsWithInput,
) -> Result<(ScriptTool, SessionTool), LeftOut> {
    let script = ScriptTool {
        name: tool.name.clone(),
        declared: declared_by(file, tool)?,
        started_by: StartedBy::Command(tool.command.clone()),
        runs: runs.clone(),
    };
    let declared_in = DeclaredIn::TheFile {
        file: checkout.join(file),
        tool: tool.name.clone(),
    };
    served(script, declared_in, earlier)
        .map_err(|why| left_out_of_the_file(file, &tool.name, tool.line, &why))
}

fn served(
    script: ScriptTool,
    declared_in: DeclaredIn,
    earlier: &[&SessionTool],
) -> Result<(ScriptTool, SessionTool), String> {
    let tool = SessionTool::of_a_script(script.clone(), declared_in);
    match tool_refused_beside(&tool, earlier.iter().copied()) {
        Some(refused) => Err(refused),
        None => Ok((script, tool)),
    }
}

fn script_beside(declared_in: &Path, files: &[PathBuf]) -> Result<PathBuf, String> {
    let beside: Vec<&PathBuf> = files
        .iter()
        .filter(|file| file.file_stem() == declared_in.file_stem() && !is_a_declaration(file))
        .filter(|file| file.is_file())
        .collect();
    let may_run: Vec<&PathBuf> = beside
        .iter()
        .copied()
        .filter(|file| may_be_run(file))
        .collect();
    match (may_run.as_slice(), beside.as_slice()) {
        ([script], _) => Ok((*script).clone()),
        ([], []) => {
            let name = name_of(declared_in);
            Err(format!(
                "its script is missing: put one beside it named {name}, or {name} with an ending, such as {name}.sh"
            ))
        }
        ([], [script, ..]) => Err(format!(
            "its script {0} may not be run: chmod +x {0}",
            file_name(script)
        )),
        (several, _) => Err(format!(
            "more than one script is beside it, {}: keep one of that name",
            several
                .iter()
                .map(|script| file_name(script))
                .collect::<Vec<_>>()
                .join(" and ")
        )),
    }
}

fn may_be_run(file: &Path) -> bool {
    file.metadata()
        .is_ok_and(|metadata| metadata.permissions().mode() & MAY_BE_RUN != 0)
}

fn file_name(file: &Path) -> String {
    let name = file.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

impl ScriptTool {
    pub(crate) fn answer(
        &self,
        top: &Path,
        env: &BTreeMap<String, Option<String>>,
        arguments: &Value,
    ) -> Result<String, Refused> {
        let ScriptTool {
            name,
            declared,
            started_by,
            runs,
        } = self;
        let (program, args) = started_by.program_and_args(top);
        let given = declared
            .given(arguments)
            .map_err(|wrong| Refused::ByTheDeclaration(format!("{name} was not run: {wrong}")))?;
        let mut env = env.clone();
        env.extend(given.env);
        let ran = runs
            .run(&WithInput {
                program: &program,
                args: &args,
                dir: top,
                env: &env,
                input: given.json.as_bytes(),
                limit: declared.time_limit,
                stdout_kept_from_its_start: declared.answer_bytes(),
                stderr_kept_from_its_end: STDERR_KEPT_BYTES,
            })
            .map_err(|error| {
                Refused::WithoutAnEndOfItsOwn(format!(
                    "{name} did not start: {}. A script names what runs it in its first line, such as #!/bin/sh",
                    error.why()
                ))
            })?;
        let how = match ran.end {
            EndWithInput::ByItself(How::Exited { code: 0 }) => {
                return Ok(answered(name, declared, ran.stdout));
            }
            EndWithInput::ByItself(How::Exited { code }) => {
                let how = format!("{name} failed with exit code {code}");
                return Err(Refused::ByTheScript(refusal(&how, &ran.stderr)));
            }
            EndWithInput::ByItself(How::Signaled { signal }) => {
                format!("{name} was ended by signal {signal}")
            }
            EndWithInput::ByItself(How::OutOfMemory) => format!("{name} ran out of memory"),
            EndWithInput::AtItsLimit => format!(
                "{name} did not end within its time limit of {:?}, so it was ended with all it had started",
                declared.time_limit
            ),
        };
        Err(Refused::WithoutAnEndOfItsOwn(refusal(&how, &ran.stderr)))
    }
}

fn answered(name: &str, declared: &Declaration, stdout: KeptOutput) -> String {
    let KeptOutput {
        mut bytes,
        left_out,
    } = stdout;
    if left_out == 0 {
        return String::from_utf8_lossy(&bytes).into_owned();
    }
    let cut_inside_a_character = std::str::from_utf8(&bytes)
        .err()
        .filter(|error| error.error_len().is_none())
        .map(|error| error.valid_up_to());
    let whole = bytes.len();
    bytes.truncate(cut_inside_a_character.unwrap_or(whole));
    let left_out = left_out + whole - bytes.len();
    format!(
        "{}\n\nwf left out the last {left_out} bytes of this answer, since {name} answers with at most {}K.",
        String::from_utf8_lossy(&bytes),
        declared.answer_kib
    )
}

fn refusal(how: &str, stderr: &KeptOutput) -> String {
    let said = String::from_utf8_lossy(&stderr.bytes);
    let said = said.trim_end();
    if said.is_empty() {
        return format!("{how}. It wrote nothing to stderr.");
    }
    let which = match stderr.left_out {
        0 => "Its stderr",
        _ => "The end of its stderr",
    };
    format!("{how}. {which}:\n{said}")
}

#[cfg(test)]
mod tests;
