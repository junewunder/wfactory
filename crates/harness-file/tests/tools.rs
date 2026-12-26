use std::path::Path;

use harness_file::{Command, HarnessFile, Mistakes};

const AROUND: &str = "\
[check.lint]
command = \"make lint\"
time = \"1m\"

[tool.good]
command = \"./good.sh\"
description = \"A good one\"
time = \"1s\"
";

fn with_a_tool(lines: &str) -> String {
    format!("format = 1\ntools = \"lookups\"\n\n{lines}\n{AROUND}")
}

fn told_of_tools(read: &HarnessFile) -> Vec<(&str, String)> {
    let told = read.tool_mistakes.iter();
    told.map(|told| (told.tool.as_str(), told.mistake.to_string()))
        .collect()
}

#[test]
fn a_tool_is_read_with_its_command_and_its_line_and_a_folder_with_its_name() -> Result<(), Mistakes>
{
    let read = HarnessFile::parse(&with_a_tool(
        "[tool.find.input.word]\ntype = \"string\"\n\n[tool.find]\ncommand = [\"sh\", \"find.sh\"]",
    ))?;
    assert_eq!(read.tool_folder.as_deref(), Some(Path::new("lookups")));
    let tools: Vec<(&str, usize)> = read
        .tools
        .iter()
        .map(|tool| (tool.name.as_str(), tool.line))
        .collect();
    assert_eq!(tools.first().map(|(name, _)| *name), Some("find"));
    assert_eq!(tools.get(1), Some(&("good", 13)));
    let words = Command::Words(vec!["sh".to_owned(), "find.sh".to_owned()]);
    assert_eq!(read.tools.first().map(|tool| &tool.command), Some(&words));
    Ok(())
}

#[test]
fn a_mistake_in_one_tool_leaves_out_that_tool_alone() -> Result<(), Mistakes> {
    for (lines, line, starts) in [
        (
            "[tool.bad]\ntime = \"1s\"",
            4,
            "tool.bad.command: this is missing",
        ),
        (
            "[tool.bad]\ncomand = \"a\"",
            5,
            "tool.bad.comand: there is no such key; write command",
        ),
        (
            "[tool.bad]\ncommand = \"\"",
            5,
            "tool.bad.command: this names no program",
        ),
        (
            "[tool.bad]\ncommand = [\n  \"a\",\n  b,\n]",
            7,
            "tool.bad.command: string values must be quoted",
        ),
        (
            "[tool.bad]\ncommand = \"a\"\ntime = 10s",
            6,
            "tool.bad.time: ",
        ),
        (
            "[tool.bad]\ncommand = \"a\"\ntime",
            6,
            "tool.bad.time: key with no value",
        ),
        (
            "[tool.bad]\ncommand = \"a\"\n[tool.bad.input.word]\ntype = string",
            7,
            "tool.bad.input.word.type: ",
        ),
        (
            "[tool.bad]\ncommand = \"a\"\n[[tool.bad.example]]\nrefused = yes",
            7,
            "",
        ),
        (
            "[tool.bad]\ncommand = [\"a\"",
            5,
            "tool.bad.command: this list has no end",
        ),
        (
            "[tool.bad]\ncommand = \"\"\"a",
            5,
            "tool.bad.command: this text has no end",
        ),
        ("[tool.bad\ncommand = \"a\"", 4, "tool.bad: unclosed table"),
        ("[tool]\nbad = 3", 5, "tool.bad: this is not a table"),
        (
            "[tool]\nbad = { command = 3 }",
            5,
            "tool.bad.command: this is not a list",
        ),
        (
            "[tool.bad]\ncommand = \"a\"\n[tool.bad]\ncommand = \"b\"",
            6,
            "tool.bad: this is given twice",
        ),
    ] {
        let read = HarnessFile::parse(&with_a_tool(lines))?;
        let told = told_of_tools(&read);
        let expected = format!("wf.toml:{line}: {starts}");
        assert!(
            told.len() == 1
                && told
                    .iter()
                    .all(|(tool, told)| *tool == "bad" && told.starts_with(&expected)),
            "{lines}\ngave {told:#?}, not {expected}"
        );
        let names: Vec<&str> = read.tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, ["good"], "{lines}");
        assert_eq!(read.checks.len(), 1, "{lines}");
    }
    Ok(())
}

#[test]
fn a_mistake_outside_the_tools_or_one_that_may_hide_a_table_refuses_the_whole_file() {
    for (text, starts) in [
        (
            with_a_tool("[check.a]\ntime = \"1m\""),
            "wf.toml:4: check.a.command: ",
        ),
        (
            with_a_tool(
                "[tool.bad]\ndescription = \"\"\"a\n[check.a]\ncommand = \"\"\"make\"\"\"\ntime = \"1m\"",
            ),
            "wf.toml:",
        ),
        (with_a_tool("[tool]\n[tool"), "wf.toml:5: "),
        (
            "format = 1\ntools = 3\n".to_owned(),
            "wf.toml:2: tools: this is not the name of a folder",
        ),
        (
            "format = 1\ntool = 3\n".to_owned(),
            "wf.toml:2: tool: this is not a table",
        ),
        (
            "format = 1\n[tools.find]\ncommand = \"a\"\n".to_owned(),
            "wf.toml:2: tools: this is not the name of a folder; write tools = \"FOLDER\"",
        ),
    ] {
        let refused = HarnessFile::parse(&text)
            .err()
            .map(|refused| refused.to_string());
        assert!(
            refused
                .as_ref()
                .is_some_and(|refused| refused.starts_with(starts)),
            "{text}\ngave {refused:?}"
        );
    }
}
