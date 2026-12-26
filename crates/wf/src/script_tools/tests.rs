use std::path::{Path, PathBuf};
use std::time::Duration;

use lane::{AnswerPart, Submitter};
use os::RunsWithInput;
use serde_json::{Value, json};

use super::{LeftOut, ScriptTools, Sources};
use crate::mcp::{Checkout, SessionTool};

const FOLDER: &str = "lookups";
const SAYS: &str = "description = \"Say it\"\ntime = \"20s\"\n";
const WORD: &str = "[input.word]\ntype = \"string\"\ndescription = \"A word\"\n";

fn in_folders(folders: &[&str]) -> Sources {
    Sources {
        folders: folders.iter().map(PathBuf::from).collect(),
        ..Sources::default()
    }
}

struct Here(tempfile::TempDir);

impl Here {
    fn new() -> Here {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(FOLDER)).unwrap();
        Here(dir)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.path().join(FOLDER).join(name)
    }

    fn declares(&self, name: &str, text: &str) -> &Here {
        std::fs::write(self.file(&format!("{name}.toml")), text).unwrap();
        self
    }

    fn script(&self, file: &str, script: &str) -> &Here {
        os::write_program(self.file(file), format!("#!/bin/sh\n{script}\n")).unwrap();
        self
    }

    fn found(&self, beside: &[SessionTool]) -> ScriptTools {
        ScriptTools::of(
            &in_folders(&[FOLDER]),
            self.0.path(),
            beside,
            &RunsWithInput::default(),
        )
    }

    fn call(&self, tool: &SessionTool, arguments: &Value) -> Result<String, String> {
        let checkout = Checkout {
            root: self.0.path(),
            gh: &lane::Gh::on(crate::SystemClock),
            state_dir: self.0.path(),
            starting: &lane::Starting::of(lane::Repo::new(self.0.path())),
            record: crate::CheckRecord::none(),
            session: None,
            default_branch: &crate::DefaultBranch::default(),
        };
        let answer = tool.call.call_on(&checkout, arguments)?;
        let [AnswerPart::Own(said)] = answer.parts() else {
            panic!("{answer:?}")
        };
        Ok(said.clone())
    }

    fn says(&self, more: &str, script: &str, arguments: &Value) -> Result<String, String> {
        self.declares("say", &format!("{SAYS}{more}"))
            .script("say.sh", script);
        let found = self.found(&[]);
        assert_eq!(found.left_out, []);
        self.call(&found.tools[0], arguments)
    }
}

fn why<'l>(left_out: &'l [LeftOut], file: &str) -> &'l str {
    let file = Path::new(FOLDER).join(file);
    let left = left_out.iter().find(|left| left.file == file);
    &left
        .unwrap_or_else(|| panic!("{file:?} in {left_out:?}"))
        .why
}

#[test]
fn a_declaration_that_cannot_be_used_is_named_with_its_file_and_the_others_are_tools() {
    let here = Here::new();
    here.declares("good", SAYS).script("good", "echo hello");
    here.declares("mute", "time = \"1s\"\n").script("mute", ":");
    here.declares("alone", SAYS);
    here.declares("asleep", SAYS);
    std::fs::write(here.file("asleep.py"), "print()").unwrap();
    here.declares("twice", SAYS)
        .script("twice.sh", ":")
        .script("twice.py", ":");
    here.declares("submit", SAYS).script("submit.sh", ":");
    here.declares("two-words", SAYS).script("two-words.sh", ":");
    here.declares("broken", "description = \"x\"\ntime 1\n");
    here.script("undeclared.sh", ":");
    let factorys_own = here.found(&[]).tools;
    assert_eq!(factorys_own.len(), 1);
    assert_eq!(factorys_own[0].name, "good");

    let left_out = here.found(&factorys_own).left_out;
    for (file, said) in [
        ("good.toml", "two factory tools are named \"good\""),
        ("mute.toml", "it has no description"),
        ("alone.toml", "its script is missing"),
        ("asleep.toml", "chmod +x asleep.py"),
        ("twice.toml", "twice.py and twice.sh"),
        ("submit.toml", "name of a harness tool"),
        ("two-words.toml", "ASCII letters"),
        ("broken.toml", "line 2: "),
    ] {
        let why = why(&left_out, file);
        assert!(why.contains(said), "{file}: {why}");
    }
    assert_eq!(left_out.len(), 8, "{left_out:?}");
}

#[test]
fn a_folder_that_is_not_there_is_named_and_the_next_one_is_read() {
    let here = Here::new();
    here.declares("say", SAYS).script("say.sh", ":");
    let folders = in_folders(&["gone", FOLDER]);
    let found = ScriptTools::of(&folders, here.0.path(), &[], &RunsWithInput::default());
    assert_eq!(found.tools.len(), 1);
    assert_eq!(found.left_out.len(), 1);
    assert_eq!(found.left_out[0].file, Path::new("gone"));
    assert_eq!(folders.names(here.0.path()), ["say"]);
}

#[test]
fn quotes_and_substitutions_reach_the_script_unchanged_and_wrong_inputs_do_not_start_it() {
    let here = Here::new();
    let word = "a \"b\" 'c' $(touch made) `touch made` \\ $HOME;\n*";
    let script = "touch started; printf %s \"$INPUT_WORD\"; printf '|'; cat";
    let given = json!({ "word": word });
    let started = here.0.path().join("started");
    for (arguments, named) in [
        (json!({ "word": 3 }), "\"word\" takes type string"),
        (json!({}), "\"word\" is missing"),
        (json!({ "word": "a", "wrd": "b" }), "no input \"wrd\""),
    ] {
        let refused = here.says(WORD, script, &arguments).unwrap_err();
        assert!(refused.contains(named), "{refused}");
        assert!(!started.exists(), "{refused}");
    }
    let said = here.says(WORD, script, &given).unwrap();
    assert!(started.exists());
    let (as_variable, as_json) = said.split_at(word.len());
    assert_eq!(as_variable, word);
    let as_json: Value = serde_json::from_str(as_json.strip_prefix('|').unwrap()).unwrap();
    assert_eq!(as_json, given);
    assert!(!here.0.path().join("made").exists());
}

#[test]
fn a_script_that_fails_refuses_with_the_end_of_its_stderr() {
    let here = Here::new();
    let nothing = json!({});
    assert_eq!(
        here.says("", "echo half; echo no such word >&2; exit 4", &nothing),
        Err(String::from(
            "say failed with exit code 4. Its stderr:\nno such word"
        ))
    );
    assert_eq!(
        here.says("", "exit 1", &nothing),
        Err(String::from(
            "say failed with exit code 1. It wrote nothing to stderr."
        ))
    );
    let long = "head -c 9000 /dev/zero | tr '\\0' x >&2; echo last >&2; exit 1";
    let refused = here.says("", long, &nothing).unwrap_err();
    assert!(refused.contains("The end of its stderr:\nxxx"));
    assert!(refused.ends_with("xlast") && refused.len() < 4300);
}

#[test]
fn an_answer_longer_than_its_size_limit_is_cut_and_says_so() {
    let here = Here::new();
    let script = "printf x; for n in $(seq 1000); do printf é; done";
    let said = here.says("size = \"1K\"\n", script, &json!({})).unwrap();
    let (kept, notice) = said.split_once("\n\n").unwrap();
    assert_eq!(kept, format!("x{}", "é".repeat(511)));
    assert_eq!(
        notice,
        "wf left out the last 978 bytes of this answer, since say answers with at most 1K."
    );
}

#[test]
fn a_script_past_its_limit_is_refused_and_its_child_is_gone() {
    let here = Here::new();
    let script = "sleep 300 & echo $! > child; echo waiting >&2; wait";
    let refused = here
        .declares("say", &SAYS.replace("20s", "1s"))
        .script("say.sh", script)
        .found(&[])
        .tools
        .first()
        .map(|tool| here.call(tool, &json!({})))
        .unwrap()
        .unwrap_err();
    assert!(
        refused.contains("within its time limit of 1s") && refused.ends_with("waiting"),
        "{refused}"
    );
    let child = std::fs::read_to_string(here.0.path().join("child")).unwrap();
    let still_runs = || {
        let sent = std::process::Command::new("kill")
            .args(["-0", child.trim()])
            .output()
            .unwrap();
        sent.status.success()
    };
    for _ in 0..200 {
        if !still_runs() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("the child {child} still runs");
}

#[test]
fn a_tool_that_holds_data_is_served_beside_those_that_pass_a_function() {
    use crate::mcp::for_tests::{lane_session, serving};
    let here = Here::new();
    here.declares("say", &format!("{SAYS}{WORD}"))
        .script("say.sh", "pwd");
    let tools = here.found(&[]).tools;
    assert_eq!(
        tools[0].input_schema,
        json!({
            "type": "object",
            "properties": { "word": { "type": "string", "description": "A word" } },
            "required": ["word"],
            "additionalProperties": false,
        })
    );
    let state = tempfile::tempdir().unwrap();
    let os = test_services::Scripted::new();
    let mut session = lane_session(Submitter::Session, Vec::new());
    if let crate::mcp::Served::Lane(scope) = &mut session {
        scope.workspace = here.0.path().canonicalize().unwrap();
    }
    let mut server = serving(session, state.path(), &os);
    server.tools = &tools;
    let call = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "say", "arguments": { "word": "a" } },
    });
    let mut reply = Vec::new();
    server
        .serve([Ok(call.to_string())].into_iter(), &mut reply)
        .unwrap();
    let result = serde_json::from_slice::<Value>(&reply).unwrap()["result"].take();
    assert_eq!(result["isError"], false, "{result}");
    assert_eq!(
        Path::new(result["content"][0]["text"].as_str().unwrap().trim_end()),
        here.0.path().canonicalize().unwrap()
    );
}
