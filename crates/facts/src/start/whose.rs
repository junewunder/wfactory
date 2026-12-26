use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;
use wf::MCP_SERVER;
use wf::first_look::WorkTree;

use super::first_request::What;

const APPS_FOLDER: &str = ".claude";
const SKILLS: &str = "skills";
const COMMANDS: &str = "commands";
const AGENTS: &str = "agents";
const SKILL_FILE: &str = "SKILL.md";
const SETTINGS: &str = "settings.json";
const SERVERS: &str = ".mcp.json";
const OF_A_SERVER: &str = "mcp__";
const OF_A_PLUGIN: &str = "plugin_";
const READ_WITH_THE_PROJECT: &str = "Project";
const NAMES_AN_AGENT: &str = "name:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Owner {
    Repository,
    Factory,
    Person,
    App,
}

impl Owner {
    pub const ALL: [Owner; 4] = [Owner::Repository, Owner::Factory, Owner::Person, Owner::App];

    pub fn in_words(self) -> &'static str {
        match self {
            Owner::Repository => "this repository's files",
            Owner::Factory => "the factory's server",
            Owner::Person => "the person's own settings",
            Owner::App => "the app",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Prompt,
    Context,
    InstructionFiles,
    Skills,
    Agents,
    Tools,
    ToolNames,
    ServerInstructions,
    Hooks,
}

impl Part {
    pub fn in_words(self) -> &'static str {
        match self {
            Part::Prompt => "prompt",
            Part::Context => "account, git and model",
            Part::InstructionFiles => "instruction files",
            Part::Skills => "list of skills",
            Part::Agents => "list of agents",
            Part::Tools => "tools",
            Part::ToolNames => "names of tools not yet loaded",
            Part::ServerInstructions => "server instructions",
            Part::Hooks => "words of hooks",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Piece {
    pub owner: Owner,
    pub part: Part,
    pub name: String,
}

#[derive(Default)]
pub struct Places {
    root: PathBuf,
    work_trees: Vec<PathBuf>,
    ever_committed: BTreeSet<String>,
    agents: BTreeSet<String>,
    servers: BTreeSet<String>,
    plugins: BTreeSet<String>,
    of_the_person: Option<PathBuf>,
}

fn json_in(file: &Path) -> Value {
    std::fs::read(file)
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default()
}

fn keys(of: &Value) -> impl Iterator<Item = &String> {
    of.as_object().into_iter().flat_map(|object| object.keys())
}

fn as_in_a_tools_name(server: &str) -> String {
    server
        .chars()
        .map(|letter| match letter {
            '-' | '_' => letter,
            letter if letter.is_ascii_alphanumeric() => letter,
            _ => '_',
        })
        .collect()
}

fn agents_in(folder: &Path) -> BTreeSet<String> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    files
        .filter_map(|file| std::fs::read_to_string(file.path()).ok())
        .filter_map(|text| {
            let name = text
                .lines()
                .find_map(|line| line.strip_prefix(NAMES_AN_AGENT))?;
            Some(name.trim().trim_matches(['"', '\'']).to_owned())
        })
        .collect()
}

fn files_of_a_skill(name: &str) -> [String; 2] {
    [
        format!("{SKILLS}/{name}/{SKILL_FILE}"),
        format!("{COMMANDS}/{}.md", name.replace(':', "/")),
    ]
}

fn stays_below(path: &str) -> bool {
    !path.starts_with('/') && path.split('/').all(|part| part != "..")
}

impl Places {
    pub fn of(
        root: &Path,
        work_trees: impl Iterator<Item = PathBuf>,
        of_the_person: Option<PathBuf>,
    ) -> anyhow::Result<Places> {
        let mut work_trees: Vec<PathBuf> = work_trees.chain([root.to_path_buf()]).collect();
        work_trees.sort_by_key(|tree| std::cmp::Reverse(tree.components().count()));
        let folders = [SKILLS, COMMANDS, AGENTS].map(|kind| format!("{APPS_FOLDER}/{kind}"));
        let ever_committed = match WorkTree::around(root) {
            Some(tree) => {
                let mut asked = vec![
                    "log",
                    "--all",
                    "--format=",
                    "--name-only",
                    "--no-renames",
                    "-z",
                    "--",
                ];
                asked.extend(folders.iter().map(String::as_str));
                String::from_utf8_lossy(&tree.git(&asked, None, None)?)
                    .split(['\0', '\n'])
                    .filter(|path| !path.is_empty())
                    .map(str::to_owned)
                    .collect()
            }
            None => BTreeSet::new(),
        };
        let settings = json_in(&root.join(APPS_FOLDER).join(SETTINGS));
        Ok(Places {
            root: root.to_path_buf(),
            work_trees,
            ever_committed,
            agents: agents_in(&root.join(APPS_FOLDER).join(AGENTS)),
            servers: keys(&json_in(&root.join(SERVERS))["mcpServers"])
                .map(|server| as_in_a_tools_name(server))
                .collect(),
            plugins: keys(&settings["enabledPlugins"])
                .filter(|plugin| settings["enabledPlugins"][plugin.as_str()] == true)
                .map(|plugin| match plugin.split_once('@') {
                    Some((name, _)) => name.to_owned(),
                    None => plugin.clone(),
                })
                .collect(),
            of_the_person,
        })
    }

    fn work_tree_around(&self, path: &Path) -> Option<&Path> {
        self.work_trees
            .iter()
            .find(|tree| path.starts_with(tree))
            .map(PathBuf::as_path)
    }

    fn has(&self, started_in: Option<&Path>, below_the_apps_folder: &str) -> bool {
        let tree = started_in.and_then(|folder| self.work_tree_around(folder));
        let started_below = started_in
            .zip(tree)
            .and_then(|(folder, tree)| folder.strip_prefix(tree).ok())
            .unwrap_or(Path::new(""));
        started_below.ancestors().any(|folder| {
            let file = folder.join(APPS_FOLDER).join(below_the_apps_folder);
            self.holds(tree, &file)
        })
    }

    fn holds(&self, tree: Option<&Path>, file: &Path) -> bool {
        let Some(name) = file.to_str().filter(|name| stays_below(name)) else {
            return false;
        };
        self.ever_committed.contains(name)
            || [tree, Some(&self.root)]
                .into_iter()
                .flatten()
                .any(|tree| tree.join(file).is_file())
    }

    fn of_a_skill(&self, started_in: Option<&Path>, name: &str) -> Owner {
        let files = files_of_a_skill(name);
        let is_the_persons = self.of_the_person.as_ref().is_some_and(|folder| {
            files
                .iter()
                .any(|file| stays_below(file) && folder.join(file).is_file())
        });
        if is_the_persons {
            return Owner::Person;
        }
        if files.iter().any(|file| self.has(started_in, file)) {
            return Owner::Repository;
        }
        let Some((before, skill)) = name.rsplit_once(':') else {
            return Owner::App;
        };
        let tree = started_in.and_then(|folder| self.work_tree_around(folder));
        let in_a_subfolder = Path::new(before)
            .join(APPS_FOLDER)
            .join(SKILLS)
            .join(skill)
            .join(SKILL_FILE);
        match self.plugins.contains(before) || self.holds(tree, &in_a_subfolder) {
            true => Owner::Repository,
            false => Owner::Person,
        }
    }

    fn of_an_agent(&self, started_in: Option<&Path>, name: &str) -> Owner {
        let of_a_plugin_here = name
            .split_once(':')
            .is_some_and(|(plugin, _)| self.plugins.contains(plugin));
        let is_here = of_a_plugin_here
            || self.agents.contains(name)
            || self.has(started_in, &format!("{AGENTS}/{name}.md"));
        match is_here {
            true => Owner::Repository,
            false => Owner::Person,
        }
    }

    fn of_a_server(&self, server: &str) -> Owner {
        let server = as_in_a_tools_name(server);
        let of_a_plugin_here = || {
            server.strip_prefix(OF_A_PLUGIN).is_some_and(|of| {
                self.plugins.iter().any(|plugin| {
                    of.strip_prefix(as_in_a_tools_name(plugin).as_str())
                        .is_some_and(|rest| rest.starts_with('_'))
                })
            })
        };
        if server == MCP_SERVER {
            Owner::Factory
        } else if self.servers.contains(&server) || of_a_plugin_here() {
            Owner::Repository
        } else {
            Owner::Person
        }
    }

    fn of_a_tool(&self, name: &str) -> Owner {
        name.strip_prefix(OF_A_SERVER)
            .and_then(|tool| tool.split_once("__"))
            .map_or(Owner::App, |(server, _)| self.of_a_server(server))
    }

    fn of_instructions(
        &self,
        started_in: Option<&Path>,
        path: &Path,
        scope: &str,
    ) -> (Owner, String) {
        let within = [self.work_tree_around(path), started_in]
            .into_iter()
            .flatten()
            .find_map(|folder| path.strip_prefix(folder).ok())
            .filter(|_| scope == READ_WITH_THE_PROJECT);
        match within {
            Some(within) => (Owner::Repository, within.display().to_string()),
            None => (Owner::Person, path.display().to_string()),
        }
    }

    pub fn piece(&self, started_in: Option<&Path>, what: &What) -> Option<Piece> {
        let (owner, part, name) = match what {
            What::Prompt => (Owner::App, Part::Prompt, String::new()),
            What::Context => (Owner::App, Part::Context, String::new()),
            What::Instructions { path, scope } => {
                let (owner, name) = self.of_instructions(started_in, path, scope);
                (owner, Part::InstructionFiles, name)
            }
            What::Skill(name) => (
                self.of_a_skill(started_in, name),
                Part::Skills,
                name.clone(),
            ),
            What::Agent { name, built_in } => {
                let owner = match built_in {
                    true => Owner::App,
                    false => self.of_an_agent(started_in, name),
                };
                (owner, Part::Agents, name.clone())
            }
            What::Tool(name) => (self.of_a_tool(name), Part::Tools, name.clone()),
            What::ToolName(name) => (self.of_a_tool(name), Part::ToolNames, name.clone()),
            What::ServerInstructions(server) => (
                self.of_a_server(server),
                Part::ServerInstructions,
                server.clone(),
            ),
            What::Hook {
                name,
                of_the_project,
            } => {
                let owner = match of_the_project {
                    true => Owner::Repository,
                    false => Owner::Person,
                };
                (owner, Part::Hooks, name.clone())
            }
            What::FirstMessage => return None,
        };
        Some(Piece { owner, part, name })
    }
}
