mod ignored;
mod past;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use wf::Hand;
use wf::first_look::WorkTree;
use wf::hook::{App, Call, Ended, Event, Moment};
use wf::report::shell::files_written;
use wf::report::{BASH_TOOL, EDIT_TOOLS};

use crate::checkout::{InCheckout, in_checkout};
use crate::cues::paths::in_our_trees;
use crate::cues::{self, By, Called, Files, Heard, Judged, Typed, commands, reads};
use crate::given::{self, Chosen, ForUnits};
use crate::guide::Guide;
use crate::personal::ForSession;

use self::ignored::{Ignored, Named};
pub use self::past::{Act, FAILURES_ARE_NOT_KEPT, Past, may_come_to, show as over_past_sessions};

pub const SOMETHING_IS_WRONG: &str =
    "Something is wrong with the guides here: guides check says what";
const GETS_NOTHING: &str = "A new session would get nothing.";
const STOPPED_FIRST: &str = "The call would first be stopped, once, with:";
const THEN_IT_RUNS: &str = "Sent again it would run, and a new session would get:";
const SAME_NAME: &str = "a guide of the same name was given, and a session gets one of a name";

pub enum Tried {
    Edit(PathBuf),
    Command(String),
    Request(String),
}

struct Would {
    stops: Vec<Called>,
    called: Vec<Called>,
    heard: Heard,
    top: PathBuf,
    not_here: Option<String>,
}

pub fn show<U: ForUnits>(tried: Tried, hand: &Hand<'_>) -> anyhow::Result<()> {
    let folder = std::env::current_dir()?;
    let root = hand.root()?;
    let Would {
        stops,
        called,
        heard,
        top,
        not_here,
    } = match tried {
        Tried::Edit(path) => edits::<U>(&folder.join(path), &folder, root),
        Tried::Command(command) => runs::<U>(command, &folder, root),
        Tried::Request(prompt) => types::<U>(prompt, &folder, root),
    }?;
    let stopped = Chosen::that_stop_a_new_session(stops);
    let stop = (!stopped.whole.is_empty()).then(|| given::stopped_with(&stopped.text()));
    let chosen = Chosen::for_a_new_session::<U>(called, &stopped);
    let text = chosen.text();
    let Chosen { whole, only_named } = chosen;
    let told = || stopped.whole.iter().chain(&whole).chain(&only_named);
    let InCheckout { mut guides, faults } = in_checkout(&top)?;
    if let Some(tree) = WorkTree::around(&top) {
        guides.extend(ForSession::at(None).beside(&tree));
    }
    let not_given: Vec<(&Guide, String)> = guides
        .iter()
        .filter(|guide| !told().any(|called| called.guide == **guide))
        .filter_map(|guide| match cues::judge(guide, &heard) {
            Judged::HasNoSuchCue => None,
            Judged::DoesNot(why) => Some((guide, why)),
            Judged::Calls { .. } => Some((
                guide,
                not_here.clone().unwrap_or_else(|| SAME_NAME.to_owned()),
            )),
        })
        .collect();
    let mut human: Vec<String> = Vec::new();
    if let Some(stop) = &stop {
        human.push(format!("{STOPPED_FIRST}\n\n{stop}"));
    }
    if !text.is_empty() {
        human.extend(stop.is_some().then(|| format!("\n{THEN_IT_RUNS}\n")));
        human.push(text.clone());
    }
    if human.is_empty() {
        human.push(GETS_NOTHING.to_owned());
    }
    if !not_given.is_empty() {
        human.push(String::from("\nNot given:"));
        human.extend(
            not_given
                .iter()
                .map(|(guide, why)| format!("  {}: {why}", named(guide))),
        );
    }
    if !faults.is_empty() {
        human.push(format!("\n{SOMETHING_IS_WRONG}"));
    }
    let with_what_called = |all: &[Called]| -> Vec<Value> {
        all.iter()
            .map(|Called { guide, by, .. }| with(guide, json!({ "by": shown(by) })))
            .collect()
    };
    let not_given: Vec<Value> = not_given
        .iter()
        .map(|(guide, why)| with(guide, json!({ "why": why })))
        .collect();
    hand.show(
        &human.join("\n"),
        &json!({
            "stopped_with": stop,
            "stopped_by": with_what_called(&stopped.whole),
            "text": text,
            "given": with_what_called(&whole),
            "only_named": with_what_called(&only_named),
            "not_given": not_given,
            "faults": faults,
        }),
    )
}

fn edits<U: ForUnits>(file: &Path, folder: &Path, root: &Path) -> anyhow::Result<Would> {
    let call = call(EDIT_TOOLS[0], json!({ "file_path": file }));
    let before = event(folder, Moment::BeforeTool(call.clone()));
    let stops = cues::that_stop(&before, U::MAY_STOP_EDITS);
    let called = given::called_for_in_an_opened_session::<U>(&ended(call, folder))?;
    let mut here = in_our_trees(folder, vec![file]);
    Ok(match here.pop() {
        Some((tree, path)) => Would {
            stops,
            called,
            heard: Heard::Edit {
                path,
                files: Files::just_edited(tree.folder()),
            },
            top: tree.folder().to_path_buf(),
            not_here: None,
        },
        None => Would {
            stops,
            called,
            heard: Heard::Edit {
                path: file.to_path_buf(),
                files: Files::just_edited(root),
            },
            top: root.to_path_buf(),
            not_here: Some(format!(
                "{} is in no checkout of this repository",
                file.display()
            )),
        },
    })
}

fn runs<U: ForUnits>(command: String, folder: &Path, root: &Path) -> anyhow::Result<Would> {
    let call = call(BASH_TOOL, json!({ "command": command }));
    let before = event(folder, Moment::BeforeTool(call.clone()));
    let after = ended(call, folder);
    let mut called = given::called_for_in_an_opened_session::<U>(&before)?;
    called.extend(given::called_for_in_an_opened_session::<U>(&after)?);
    let stops = cues::that_stop(&before, U::MAY_STOP_EDITS);
    let written = files_written(&command, folder);
    let here: Vec<(WorkTree, Named)> = written
        .named
        .iter()
        .flat_map(|file| {
            let is_only_removed = written.only_removed.contains(file);
            let named = move |(tree, path)| {
                let named = Named {
                    path,
                    is_only_removed,
                };
                (tree, named)
            };
            in_our_trees(folder, vec![file]).into_iter().map(named)
        })
        .collect();
    let first = here.first().map(|(tree, _)| tree.clone());
    let top = first.as_ref().map_or(root, WorkTree::folder).to_path_buf();
    let named: Vec<Named> = here
        .into_iter()
        .filter(|(tree, _)| tree.folder() == top)
        .map(|(_, named)| named)
        .collect();
    let (ignored, changes) = match first {
        Some(tree) => {
            let mut ignored = Ignored::by(tree);
            ignored.look_up(&named)?;
            named.into_iter().partition(|named| ignored.holds(named))
        }
        None => (Vec::new(), named),
    };
    let paths = |all: Vec<Named>| all.into_iter().map(|named| named.path).collect();
    let (ignored, changes): (Vec<PathBuf>, Vec<PathBuf>) = (paths(ignored), paths(changes));
    if !changes.is_empty() {
        let changed: Vec<&Path> = changes.iter().map(PathBuf::as_path).collect();
        called.extend(given::called_for_by_changes::<U>(&after, &top, &changed)?);
    }
    Ok(Would {
        stops,
        called,
        heard: Heard::Command {
            text: command,
            changes,
            ignored,
            started: commands::started_by(&after),
            read: reads::read_in_the_shell(&after),
            files: Files::just_edited(&top),
        },
        top,
        not_here: None,
    })
}

fn types<U: ForUnits>(prompt: String, folder: &Path, root: &Path) -> anyhow::Result<Would> {
    let heard = Heard::Request(Typed::read(&prompt));
    let sent = event(folder, Moment::PromptSent { prompt });
    Ok(Would {
        stops: Vec::new(),
        called: given::called_for_in_an_opened_session::<U>(&sent)?,
        heard,
        top: root.to_path_buf(),
        not_here: None,
    })
}

fn call(tool: &str, input: Value) -> Call {
    Call {
        id: None,
        tool: tool.to_owned(),
        input,
    }
}

fn ended(call: Call, folder: &Path) -> Event {
    let ended = Ended::Answered(Value::Null);
    event(folder, Moment::AfterTool { call, ended })
}

fn event(folder: &Path, moment: Moment) -> Event {
    Event {
        app: App::ClaudeCode,
        session: String::new(),
        subagent: None,
        folder: folder.to_path_buf(),
        step: None,
        permission_mode: None,
        moment,
    }
}

fn named(guide: &Guide) -> String {
    match &guide.from {
        Some(from) => format!("{} (from {from})", guide.name),
        None => guide.name.clone(),
    }
}

fn with(guide: &Guide, mut more: Value) -> Value {
    more["guide"] = json!(guide.name);
    more["file"] = json!(guide.file());
    if let Some(from) = &guide.from {
        more["from"] = json!(from);
    }
    more
}

fn shown(by: &By) -> Option<String> {
    match by {
        By::Path(path) | By::Finish(path) | By::Read(path) => Some(path.display().to_string()),
        By::Words(words) | By::Command(words) | By::Failure(words) => Some(words.clone()),
        By::Uses { package, .. } => Some(package.clone()),
        By::Question => None,
    }
}
