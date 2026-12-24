use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

use super::resolve;

const CLI: &str = "crates/wf/src/cli.rs";
const COMMANDS: &str = "crates/wf/src/commands.rs";
const FACTORY: &str = "crates/wf/src/factory.rs";
const HARNESS: &str = "crates/harness/src/main.rs";
const XTASK: &str = "xtask/src/main.rs";

struct Addition {
    file: &'static str,
    after: &'static str,
    line: fn(&str) -> String,
}

struct Change {
    adds: &'static [Addition],
    own_file: fn(&str) -> String,
    text: fn(&str) -> String,
}

const A_COMMAND: Change = Change {
    adds: &[
        Addition {
            file: CLI,
            after: "\n    StateDir,\n",
            line: |name| {
                format!(
                    "    #[command(about = \"Print the made-up {name}\")]\n    {},\n",
                    variant(name)
                )
            },
        },
        Addition {
            file: CLI,
            after: "            Command::StateDir => \"state-dir\",\n",
            line: |name| format!("            Command::{} => \"{name}\",\n", variant(name)),
        },
        Addition {
            file: COMMANDS,
            after: "mod log;\n",
            line: |name| format!("mod {name};\n"),
        },
        Addition {
            file: COMMANDS,
            after: "            state_dir: state_dir.to_path_buf(),\n        }),\n",
            line: |name| {
                format!(
                    "        Command::{} => out.show(&{name}::MadeUp),\n",
                    variant(name)
                )
            },
        },
    ],
    own_file: |name| format!("crates/wf/src/commands/{name}.rs"),
    text: |name| {
        format!(
            "use serde::Serialize;\n\nuse crate::output::Render;\n\n#[derive(Debug, Serialize)]\npub struct MadeUp;\n\nimpl Render for MadeUp {{\n    fn human(&self) -> String {{\n        String::from(\"{name}\")\n    }}\n}}\n"
        )
    },
};

const A_LINT: Change = Change {
    adds: &[
        Addition {
            file: XTASK,
            after: "mod machine_list;\n",
            line: |name| format!("mod {name};\n"),
        },
        Addition {
            file: XTASK,
            after: "    Step::reads_commits_too(\"wf API notes\", api_notes::check),\n",
            line: |name| format!("    Step::reads(\"{name} lint\", {name}::check),\n"),
        },
    ],
    own_file: |name| format!("xtask/src/{name}.rs"),
    text: |name| {
        format!(
            "use std::path::Path;\n\npub fn check(root: &Path) -> anyhow::Result<()> {{\n    anyhow::ensure!(root.is_dir(), \"{name}\");\n    Ok(())\n}}\n"
        )
    },
};

const A_TOOL: Change = Change {
    adds: &[
        Addition {
            file: HARNESS,
            after: "mod lock;\n",
            line: |name| format!("mod {name};\n"),
        },
        Addition {
            file: HARNESS,
            after: "    factory = factory.tool(experiment::tried());\n",
            line: |name| format!("    factory = factory.tool({name}::tool());\n"),
        },
    ],
    own_file: |name| format!("crates/harness/src/{name}.rs"),
    text: |name| {
        format!(
            "use wf::{{SessionTool, ToolFn, json}};\n\npub fn tool() -> SessionTool {{\n    SessionTool {{\n        name: \"{name}\".into(),\n        description: \"Answer with a made-up word.\".into(),\n        input_schema: json!({{\"type\": \"object\", \"properties\": {{}}}}),\n        call: ToolFn::Anywhere(|_, _| Ok(\"{name}\".into())),\n    }}\n}}\n"
        )
    },
};

const A_SETTING: Change = Change {
    adds: &[
        Addition {
            file: FACTORY,
            after: "    undoes_with: Option<String>,\n",
            line: |name| format!("    {name}: bool,\n"),
        },
        Addition {
            file: FACTORY,
            after: "            undoes_with: None,\n",
            line: |name| format!("            {name}: false,\n"),
        },
        Addition {
            file: FACTORY,
            after: "        self.undoes_with = Some(kind.to_owned());\n        self\n    }\n",
            line: |name| {
                format!(
                    "\n    pub fn {name}(mut self) -> Factory {{\n        self.{name} = true;\n        self\n    }}\n"
                )
            },
        },
    ],
    own_file: |name| format!("crates/wf/src/factory/{name}.rs"),
    text: |name| format!("pub const NAME: &str = \"{name}\";\n"),
};

fn variant(name: &str) -> String {
    name.split('_')
        .map(|word| {
            let (first, rest) = word.split_at(1);
            format!("{}{rest}", first.to_uppercase())
        })
        .collect()
}

impl Change {
    fn files(&self) -> Vec<&'static str> {
        let mut files: Vec<&str> = self.adds.iter().map(|adds| adds.file).collect();
        files.dedup();
        files
    }

    fn applied(&self, tree: &Path, name: &str) -> io::Result<()> {
        for Addition { file, after, line } in self.adds {
            let text = fs::read_to_string(tree.join(file))?;
            let place = text.find(after).ok_or_else(|| {
                io::Error::other(format!("{file} no longer has {after:?}: name in this test the line a new entry goes below"))
            })? + after.len();
            fs::write(
                tree.join(file),
                format!("{}{}{}", &text[..place], line(name), &text[place..]),
            )?;
        }
        let own_file = tree.join((self.own_file)(name));
        fs::create_dir_all(own_file.parent().unwrap_or(tree))?;
        fs::write(own_file, (self.text)(name))
    }
}

fn git(tree: &Path, args: &[&str]) -> io::Result<(bool, String)> {
    let output = Command::new("git").current_dir(tree).args(args).output()?;
    Ok((
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    ))
}

fn both_merge(change: &Change) -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let tree = dir.path();
    let run = |args: &[&str]| -> io::Result<String> {
        let (ran, said) = git(tree, args)?;
        assert!(ran, "git {args:?}: {said}");
        Ok(said)
    };
    let commit = |message: &str| {
        run(&["add", "."])?;
        run(&["commit", "-qm", message])
    };
    run(&["init", "-q", "-b", "base"])?;
    run(&["config", "user.name", "test"])?;
    run(&["config", "user.email", "test@example.invalid"])?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in change.files() {
        fs::create_dir_all(tree.join(file).parent().unwrap_or(tree))?;
        fs::copy(source.join(file), tree.join(file))?;
    }
    commit("before")?;
    run(&["switch", "-qc", "pr"])?;
    change.applied(tree, "made_yours")?;
    commit("pr")?;
    run(&["switch", "-q", "base"])?;
    change.applied(tree, "made_theirs")?;
    commit("base")?;
    run(&["switch", "-q", "pr"])?;
    git(tree, &["merge", "-q", "base"])?;
    let conflicted: Vec<String> = run(&["diff", "--name-only", "--diff-filter=U"])?
        .lines()
        .map(String::from)
        .collect();
    assert!(!conflicted.is_empty(), "git alone settles this fixture");
    resolve(tree, &conflicted).map_err(io::Error::other)?;
    assert_eq!(run(&["ls-files", "-u"])?, "");
    commit("merged")?;
    let merged: Vec<String> = change
        .files()
        .into_iter()
        .map(|file| fs::read_to_string(tree.join(file)))
        .collect::<io::Result<_>>()?;
    run(&["switch", "-q", "--detach", "base~1"])?;
    change.applied(tree, "made_yours")?;
    change.applied(tree, "made_theirs")?;
    for (file, merged) in change.files().into_iter().zip(merged) {
        assert_eq!(
            in_any_order(&merged),
            in_any_order(&fs::read_to_string(tree.join(file))?),
            "{file} lost a line or has one twice"
        );
        let [theirs, yours] = ["made_theirs", "made_yours"].map(|name| merged.find(name));
        assert!(theirs.is_some() && yours.is_some(), "{file}");
    }
    Ok(())
}

fn in_any_order(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
    lines.sort_unstable();
    lines
}

#[test]
fn two_changes_that_each_add_a_command_merge_with_both_there() -> io::Result<()> {
    both_merge(&A_COMMAND)
}

#[test]
fn two_changes_that_each_add_a_lint_merge_with_both_there() -> io::Result<()> {
    both_merge(&A_LINT)
}

#[test]
fn two_changes_that_each_add_a_tool_merge_with_both_there() -> io::Result<()> {
    both_merge(&A_TOOL)
}

#[test]
fn two_changes_that_each_add_a_setting_merge_with_both_there() -> io::Result<()> {
    both_merge(&A_SETTING)
}
