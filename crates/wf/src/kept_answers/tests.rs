use std::path::{Path, PathBuf};

use lane::{Submitter, ToolAnswer};
use os::RunsWithInput;
use serde_json::{Value, json};

use super::{ANSWERED_FROM_THE_CACHE, Answered};
use crate::mcp::for_tests::{lane_session, serving};
use crate::mcp::{Checkout, SessionTool, ToolFn, check_tools};
use crate::script_tools::{ScriptTools, Sources};

const DECLARED: &str = "description = \"List the notes\"\ntime = \"20s\"\nreads = [\"notes/**/*.md\"]\n\n[input.word]\ntype = \"string\"\ndescription = \"A word\"\noptional = true\n";
const LISTS: &str = "echo run >> runs; cat notes/*.md; echo \"$INPUT_WORD\"";

struct Here(tempfile::TempDir);

impl Here {
    fn new() -> Here {
        let here = Here(tempfile::tempdir().unwrap());
        for folder in ["tools", "notes", ".wf"] {
            std::fs::create_dir(here.at(folder)).unwrap();
        }
        crate::commands::open_store(&here.at(".wf"), jiff::Timestamp::UNIX_EPOCH).unwrap();
        here.write("notes/a.md", "lamp\n");
        here.write("notes/b.md", "moth\n");
        here.write("runs", "");
        here
    }

    fn at(&self, path: &str) -> PathBuf {
        self.0.path().join(path)
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.at(path), text).unwrap();
    }

    fn tool(&self, declared: &str, script: &str) -> SessionTool {
        self.write("tools/list.toml", declared);
        os::write_program(self.at("tools/list.sh"), format!("#!/bin/sh\n{script}\n")).unwrap();
        let folders = Sources {
            folders: vec![PathBuf::from("tools")],
            ..Sources::default()
        };
        let mut found = ScriptTools::of(&folders, self.0.path(), &[], &RunsWithInput::default());
        assert_eq!(found.left_out, []);
        found.tools.remove(0)
    }

    fn calls(&self, tool: &SessionTool, arguments: &Value) -> Result<Answered, String> {
        let ToolFn::Kept(kept) = &tool.call else {
            panic!("{tool:?} keeps nothing")
        };
        let checkout = Checkout {
            root: self.0.path(),
            gh: &lane::Gh::on(crate::SystemClock),
            state_dir: &self.at(".wf"),
            starting: &lane::Starting::of(lane::Repo::new(self.0.path())),
            record: crate::CheckRecord::none(),
            session: None,
            default_branch: &crate::DefaultBranch::default(),
        };
        kept.call(tool, &checkout, arguments)
    }

    fn is_kept(&self, tool: &SessionTool, arguments: &Value) -> bool {
        self.calls(tool, arguments).unwrap().from_the_cache
    }

    fn runs(&self) -> usize {
        std::fs::read_to_string(self.at("runs")).map_or(0, |runs| runs.lines().count())
    }
}

#[test]
fn an_equal_call_does_not_start_the_script_until_a_matching_file_changes_comes_or_goes() {
    let here = Here::new();
    let tool = here.tool(DECLARED, LISTS);
    let nothing = json!({});
    let first = here.calls(&tool, &nothing).unwrap();
    let second = here.calls(&tool, &nothing).unwrap();
    assert_eq!(
        first.answer,
        ToolAnswer::from(String::from("lamp\nmoth\n\n"))
    );
    assert_eq!(second.answer, first.answer);
    assert_eq!((first.from_the_cache, second.from_the_cache), (false, true));
    assert_eq!(here.runs(), 1);

    here.write("unread.txt", "beside the patterns");
    here.write("notes/unread.txt", "beside the patterns");
    assert!(here.is_kept(&tool, &nothing));

    let changes: [(&str, &dyn Fn()); 4] = [
        ("a changed byte", &|| here.write("notes/b.md", "mots\n")),
        ("a new file", &|| here.write("notes/c.md", "")),
        ("a new name", &|| {
            std::fs::rename(here.at("notes/c.md"), here.at("notes/d.md")).unwrap();
        }),
        ("a removed file", &|| {
            std::fs::remove_file(here.at("notes/a.md")).unwrap();
        }),
    ];
    for (n, (what, change)) in changes.iter().enumerate() {
        change();
        assert!(!here.is_kept(&tool, &nothing), "{what}");
        assert!(here.is_kept(&tool, &nothing), "{what}");
        assert_eq!(here.runs(), n + 2, "{what}");
    }
    assert!(!here.is_kept(&tool, &json!({ "word": "b" })));
}

#[test]
fn a_changed_script_and_a_changed_declaration_each_run_it_again() {
    let here = Here::new();
    let nothing = json!({});
    here.calls(&here.tool(DECLARED, LISTS), &nothing).unwrap();
    assert!(here.is_kept(&here.tool(DECLARED, LISTS), &nothing));
    let script = format!("{LISTS} # more");
    for declared in [
        DECLARED.to_owned(),
        DECLARED.replace("List the", "Show the"),
        DECLARED.replace("20s", "30s"),
        DECLARED.replace("[\"", "[\"other.md\", \""),
    ] {
        let tool = here.tool(&declared, &script);
        assert!(!here.is_kept(&tool, &nothing), "{declared}");
        assert!(here.is_kept(&tool, &nothing), "{declared}");
    }
    assert_eq!(here.runs(), 5);
}

#[test]
fn an_open_session_keeps_nothing_while_its_declaration_is_not_the_one_on_disk() {
    let here = Here::new();
    let nothing = json!({});
    let open = here.tool(DECLARED, LISTS);
    here.calls(&open, &nothing).unwrap();
    assert!(here.is_kept(&open, &nothing));

    here.write("tools/list.toml", &format!("# a remark\n{DECLARED}"));
    assert!(here.is_kept(&open, &nothing));

    let corrected = DECLARED.replace("[\"", "[\"helper.sh\", \"");
    for declared in [corrected.as_str(), "not a declaration"] {
        here.write("tools/list.toml", declared);
        assert!(!here.is_kept(&open, &nothing), "{declared}");
        assert!(!here.is_kept(&open, &nothing), "{declared}");
    }
    let started_again = here.tool(&corrected, LISTS);
    assert!(!here.is_kept(&started_again, &nothing));
    assert!(here.is_kept(&started_again, &nothing));
    here.write("tools/list.toml", DECLARED);
    assert!(here.is_kept(&open, &nothing));
    assert_eq!(here.runs(), 6);
}

#[test]
fn what_a_session_asked_is_kept_only_as_a_hash() {
    let here = Here::new();
    let tool = here.tool(DECLARED, "cat notes/*.md");
    let asked = json!({ "word": "chrysalis" });
    here.calls(&tool, &asked).unwrap();
    assert!(here.is_kept(&tool, &asked));
    let store = store::Store::open(&here.at(".wf/state.db"), uuid::Uuid::now_v7()).unwrap();
    let recorded: String = store
        .sql()
        .unwrap()
        .query_row("SELECT inputs FROM cache_entry", [], |row| row.get(0))
        .unwrap();
    assert!(recorded.contains("notes/a.md"), "{recorded}");
    assert!(!recorded.contains("chrysalis"), "{recorded}");
}

#[test]
fn a_refusal_is_not_kept() {
    let here = Here::new();
    let tool = here.tool(DECLARED, "echo run >> runs; [ -e ready ] && echo yes");
    for _ in 0..2 {
        let refused = here.calls(&tool, &json!({})).unwrap_err();
        assert!(refused.contains("exit code 1"), "{refused}");
    }
    here.write("ready", "");
    assert!(!here.is_kept(&tool, &json!({})));
    assert_eq!(here.runs(), 3);
}

#[test]
fn a_file_that_changed_while_the_script_ran_leaves_nothing_under_either_state() {
    for changes in [
        "echo new > notes/a.md",
        "echo new > notes/a.md; echo lamp > notes/a.md",
        "echo new > notes/new.md",
        "echo new > notes/new.md; cat notes/*.md; rm notes/new.md",
        "mkdir notes/new; echo new > notes/new/x.md; rm -r notes/new",
        "echo new > other.md; rm other.md",
        "echo '# more' >> tools/list.toml",
        "sed s/20s/30s/ tools/list.toml > new; mv new tools/list.toml",
        "sed s/20s/30s/ tools/list.toml > new; cat new > tools/list.toml; sed s/30s/20s/ new > tools/list.toml",
        "echo '# more' >> tools/list.sh",
    ] {
        let here = Here::new();
        let script = format!("{LISTS}; [ -e quiet ] || {{ {changes}; }}");
        let tool = here.tool(&DECLARED.replace("[\"", "[\"other.md\", \""), &script);
        let read = |path: &str| std::fs::read_to_string(here.at(path)).ok();
        let watched = [
            "notes/a.md",
            "notes/new.md",
            "tools/list.sh",
            "tools/list.toml",
        ];
        let before = watched.map(read);
        assert!(!here.is_kept(&tool, &json!({})), "{changes}");
        here.write("quiet", "");
        assert!(!here.is_kept(&tool, &json!({})), "{changes}");
        let is_the_state_just_kept =
            watched.map(read) == before || changes.ends_with(">> tools/list.toml");
        for (path, text) in watched.iter().zip(before) {
            match text {
                Some(text) if read(path).as_ref() != Some(&text) => here.write(path, &text),
                None if here.at(path).exists() => std::fs::remove_file(here.at(path)).unwrap(),
                _ => {}
            }
        }
        assert_eq!(
            here.is_kept(&tool, &json!({})),
            is_the_state_just_kept,
            "{changes}"
        );
    }
}

#[test]
fn calls_at_the_same_moment_run_the_script_once() {
    let here = Here::new();
    let tool = here.tool(DECLARED, &format!("{LISTS}; sleep 1"));
    let together = std::sync::Barrier::new(4);
    let from_the_cache = std::thread::scope(|scope| {
        let calls = [(); 4].map(|()| {
            scope.spawn(|| {
                together.wait();
                here.is_kept(&tool, &json!({}))
            })
        });
        calls.map(|call| call.join().unwrap())
    });
    assert_eq!(here.runs(), 1);
    assert_eq!(from_the_cache.iter().filter(|kept| !**kept).count(), 1);
}

#[test]
fn nothing_is_kept_without_patterns_or_while_no_file_matches() {
    let here = Here::new();
    let without = here.tool(
        &DECLARED.replace("reads = [\"notes/**/*.md\"]\n", ""),
        LISTS,
    );
    assert!(matches!(without.call, ToolFn::WithData(_)));
    let empty = here.tool(&DECLARED.replace("\"notes/**/*.md\"", ""), LISTS);
    assert!(matches!(empty.call, ToolFn::WithData(_)));
    let nowhere = here.tool(&DECLARED.replace("notes/", "nots/"), LISTS);
    for _ in 0..2 {
        assert!(!here.is_kept(&nowhere, &json!({})));
    }
    assert_eq!(here.runs(), 2);
}

#[test]
fn a_folder_counts_with_ignored_files_and_links_but_without_git_and_the_state() {
    let here = Here::new();
    for folder in [".git", "behind"] {
        std::fs::create_dir(here.at(folder)).unwrap();
    }
    here.write(".gitignore", "made\n");
    here.write("behind/x.md", "one");
    std::os::unix::fs::symlink("../behind", here.at("notes/link")).unwrap();
    std::os::unix::fs::symlink("nowhere", here.at("notes/broken.md")).unwrap();
    let tool = |reads: &str| here.tool(&DECLARED.replace("\"notes/**/*.md\"", reads), LISTS);
    let is_kept = |tool: &SessionTool| here.is_kept(tool, &json!({}));

    let notes = tool("\"notes/\", \"made\"");
    is_kept(&notes);
    here.write(".git/HEAD", "moved");
    here.write(".wf/more", "state");
    here.write("behind/x.md", "two");
    assert!(is_kept(&notes));
    here.write("made", "ignored by git");
    assert!(!is_kept(&notes));
    std::fs::remove_file(here.at("notes/link")).unwrap();
    std::os::unix::fs::symlink("../.wf", here.at("notes/link")).unwrap();
    assert!(!is_kept(&notes));

    std::fs::remove_file(here.at("notes/link")).unwrap();
    std::os::unix::fs::symlink("../behind", here.at("notes/link")).unwrap();
    let through_the_link = tool("\"notes\", \"notes/link/**\"");
    is_kept(&through_the_link);
    assert!(is_kept(&through_the_link));
    here.write("behind/x.md", "three");
    assert!(!is_kept(&through_the_link));
}

#[test]
fn a_linked_folder_is_no_matching_file_and_is_looked_behind_where_a_pattern_names_it() {
    let here = Here::new();
    for folder in ["behind", "links"] {
        std::fs::create_dir(here.at(folder)).unwrap();
    }
    here.write("behind/x.md", "one");
    std::os::unix::fs::symlink("../behind", here.at("links/a")).unwrap();
    std::os::unix::fs::symlink("../.wf", here.at("links/state")).unwrap();
    let tool = |reads: &str| {
        let declared = DECLARED.replace("notes/**/*.md", reads);
        here.tool(&declared, "cat links/*/x.md")
    };
    let is_kept = |tool: &SessionTool| here.is_kept(tool, &json!({}));

    for finds_only_the_link in ["links/**", "links/**/*.md", "**/*.mdd", "links/*/y.md"] {
        let tool = tool(finds_only_the_link);
        assert!(!is_kept(&tool), "{finds_only_the_link}");
        assert!(!is_kept(&tool), "{finds_only_the_link}");
    }
    for (n, through) in ["links/*/x.md", "links/*", "*/a/*.md", "links/a"]
        .iter()
        .enumerate()
    {
        let tool = tool(through);
        assert!(!is_kept(&tool), "{through}");
        here.write(".wf/more", through);
        assert!(is_kept(&tool), "{through}");
        here.write("behind/x.md", &format!("changed {n}"));
        assert!(!is_kept(&tool), "{through}");
        assert!(is_kept(&tool), "{through}");
    }
}

#[test]
fn a_link_that_leads_back_to_a_folder_above_it_is_gone_through_once() {
    let here = Here::new();
    std::os::unix::fs::symlink("..", here.at("notes/up")).unwrap();
    let tool = here.tool(&DECLARED.replace("notes/**/*.md", "notes/*"), "echo yes");
    assert!(!here.is_kept(&tool, &json!({})));
    assert!(here.is_kept(&tool, &json!({})));
}

#[test]
fn every_file_but_gits_and_the_states_can_be_named_by_one_pattern() {
    let here = Here::new();
    std::fs::create_dir(here.at(".git")).unwrap();
    let tool = here.tool(&DECLARED.replace("notes/**/*.md", "**"), "cat notes/*.md");
    assert!(!here.is_kept(&tool, &json!({})));
    here.write(".git/HEAD", "moved");
    here.write(".wf/more", "state");
    assert!(here.is_kept(&tool, &json!({})));
    here.write("new", "");
    assert!(!here.is_kept(&tool, &json!({})));
}

fn reads_a(checkout: &Checkout<'_>, arguments: &Value) -> Result<ToolAnswer, String> {
    let runs = checkout.root.join("runs");
    let ran = std::fs::read_to_string(&runs).unwrap_or_default();
    std::fs::write(&runs, format!("{ran}run\n")).map_err(|error| error.to_string())?;
    let note = std::fs::read_to_string(checkout.root.join("notes/a.md"))
        .map_err(|error| error.to_string())?;
    Ok(ToolAnswer::new()
        .own(format!("Asked {arguments}."))
        .outside("a note", note))
}

fn in_rust(call: ToolFn) -> SessionTool {
    SessionTool {
        name: String::from("list"),
        description: String::from("List the notes"),
        input_schema: json!({ "type": "object" }),
        call,
    }
}

#[test]
fn a_tool_in_rust_answers_from_the_cache_with_its_parts_and_a_last_line_that_says_so() {
    let here = Here::new();
    let tools = [in_rust(ToolFn::with_data(reads_a)).reads(["notes"])];
    check_tools(&tools).unwrap();
    let os = test_services::Scripted::new();
    let mut session = lane_session(Submitter::Session, Vec::new());
    if let crate::mcp::Served::Lane(scope) = &mut session {
        scope.workspace = here.0.path().to_path_buf();
    }
    let state_dir = here.at(".wf");
    let mut server = serving(session, &state_dir, &os);
    server.tools = &tools;
    let mut says = |arguments: &str| {
        let call = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"list","arguments":{arguments}}}}}"#
        );
        let mut reply = Vec::new();
        server.serve([Ok(call)].into_iter(), &mut reply).unwrap();
        let mut reply: Value = serde_json::from_slice(&reply).unwrap();
        match reply["result"]["content"][0]["text"].take() {
            Value::String(text) => text,
            other => panic!("{other} in {reply}"),
        }
    };
    let first = says(r#"{"a":1,"b":{"c":2,"d":3}}"#);
    assert!(first.contains("lamp") && !first.contains(ANSWERED_FROM_THE_CACHE));
    let second = says(r#"{"b":{"d":3,"c":2},"a":1}"#);
    assert_eq!(second.lines().last(), Some(ANSWERED_FROM_THE_CACHE));
    assert!(second.contains("is from outside: a note"), "{second}");
    assert_eq!(second.lines().count(), first.lines().count() + 2);
    here.write("notes/a.md", "candle\n");
    let third = says(r#"{"a":1,"b":{"c":2,"d":3}}"#);
    assert!(third.contains("candle") && !third.contains(ANSWERED_FROM_THE_CACHE));
    assert_eq!(here.runs(), 2);
}

#[test]
fn a_tool_on_a_unit_and_an_unusable_pattern_are_refused_as_the_factory_starts() {
    let refused = |tool: SessionTool| check_tools(&[tool]).unwrap_err();
    let on_a_unit = in_rust(ToolFn::OnUnit(|_, _| Ok(String::new())));
    assert!(
        on_a_unit
            .clone()
            .reads(Vec::<String>::new())
            .call
            .needs_a_unit()
    );
    let said = refused(on_a_unit.reads(["notes"]));
    assert!(
        said.contains("\"list\"") && said.contains("depend on the unit"),
        "{said}"
    );
    let opened = in_rust(ToolFn::InOpenedSessions(|_, _| Ok(String::new())));
    assert!(!opened.clone().reads(["notes"]).call.is_for_lanes());
    let said = refused(opened.reads(["notes"]).reads(["/etc/hosts"]));
    assert!(
        said.contains("\"/etc/hosts\" in reads cannot be used"),
        "{said}"
    );
}

#[test]
fn a_state_folder_without_a_database_leaves_the_tool_answering() {
    let here = Here::new();
    let tool = here.tool(DECLARED, LISTS);
    std::fs::remove_file(Path::new(&here.at(".wf")).join(crate::DATABASE_FILE)).unwrap();
    for _ in 0..2 {
        assert!(!here.is_kept(&tool, &json!({})));
    }
    assert_eq!(here.runs(), 2);
}
