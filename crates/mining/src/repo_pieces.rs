use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::Context;
use jiff::Timestamp;
use lane::{CheckAnswer, OperatorCheck, Run};
use serde::Serialize;
use serde_json::Value;
use wf::Hand;
use wf::first_look::WorkTree;

use crate::offered::OfferKind;
use crate::offers::{NamedCommand, Offered};

const SKILL_TOOL: &str = "Skill";
const AGENT_TOOLS: [&str; 2] = ["Agent", "Task"];
const OF_CLAUDE_CODE: &str = ".claude";
const SKILLS: &str = "skills";
const COMMANDS: &str = "commands";
const AGENTS: &str = "agents";
const SKILL_FILE: &str = "SKILL.md";
const MARKDOWN: &str = ".md";
const NAME: &str = "name";
const HOLDS_A_DEFINITION: [&str; 5] = ["rs", "toml", "json", "yaml", "yml"];
const OF_TESTS: [&str; 3] = ["tests", "tests.rs", "fixtures"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, strum::Display)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum PieceKind {
    Check,
    Job,
    Tool,
    Skill,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Piece {
    pub kind: PieceKind,
    pub name: String,
}

impl From<(OfferKind, String)> for Piece {
    fn from((kind, name): (OfferKind, String)) -> Piece {
        let kind = match kind {
            OfferKind::Check => PieceKind::Check,
            OfferKind::Job => PieceKind::Job,
            OfferKind::Tool => PieceKind::Tool,
        };
        Piece { kind, name }
    }
}

fn check_asked_for(name: &str) -> Piece {
    Piece::new(PieceKind::Check, name)
}

impl Piece {
    pub(crate) fn new(kind: PieceKind, name: &str) -> Piece {
        Piece {
            kind,
            name: name.to_owned(),
        }
    }

    pub(crate) fn skill(name: &str) -> Piece {
        Piece::new(PieceKind::Skill, name)
    }

    pub(crate) fn used_by(tool: &str, input: &Value) -> Vec<Piece> {
        let given = |field: &str| input[field].as_str();
        if tool == SKILL_TOOL {
            return given("skill")
                .or(given("command"))
                .map(|name| Piece::skill(name.trim_start_matches('/')))
                .into_iter()
                .collect();
        }
        if AGENT_TOOLS.contains(&tool) {
            return given("subagent_type")
                .map(|name| Piece::new(PieceKind::Agent, name))
                .into_iter()
                .collect();
        }
        let Some(served) = tool.strip_prefix(&lane::served_name("")) else {
            return Vec::new();
        };
        let runs = match served {
            lane::RUN_CHECK_TOOL => given("check").map(check_asked_for),
            lane::START_JOB_TOOL => given("name").map(|name| Piece::new(PieceKind::Job, name)),
            _ => None,
        };
        std::iter::once(Piece::new(PieceKind::Tool, served))
            .chain(runs)
            .collect()
    }

    pub(crate) fn ran_as_needed(tool: &str, input: &Value, said: &str) -> Vec<Piece> {
        let asked_for_all_needed =
            tool == lane::served_name(lane::RUN_CHECK_TOOL) && input["check"] == lane::ALL_NEEDED;
        if !asked_for_all_needed {
            return Vec::new();
        }
        CheckAnswer::each_in_words(said)
            .into_iter()
            .map(|(check, _)| check_asked_for(check))
            .collect()
    }

    pub(crate) fn kind_named_by(tool: &str) -> Option<PieceKind> {
        if tool == SKILL_TOOL {
            return Some(PieceKind::Skill);
        }
        if AGENT_TOOLS.contains(&tool) {
            return Some(PieceKind::Agent);
        }
        match tool.strip_prefix(&lane::served_name(""))? {
            lane::RUN_CHECK_TOOL => Some(PieceKind::Check),
            lane::START_JOB_TOOL => Some(PieceKind::Job),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Stands {
    pub piece: Piece,
    pub path: Option<PathBuf>,
    pub since: Option<Timestamp>,
}

pub(crate) struct RepoPieces {
    pub commands: Offered,
    pub kept_in_files: Vec<Stands>,
    pub shadowed_by_the_persons_own: Vec<String>,
    pub history_is_whole: bool,
    checks: Vec<OperatorCheck>,
    tree: Option<WorkTree>,
    tracked: BTreeSet<PathBuf>,
}

struct InItsFolder {
    kind: PieceKind,
    path: PathBuf,
    first_file: PathBuf,
    named_by_its_place: String,
}

fn in_its_folder(root: &Path, file: &Path) -> Option<InItsFolder> {
    let parts: Vec<&str> = file
        .iter()
        .map(|part| part.to_str())
        .collect::<Option<_>>()?;
    let at = parts.iter().position(|part| *part == OF_CLAUDE_CODE)?;
    let scope = parts[..at].join("/");
    let scoped = |name: String| match scope.as_str() {
        "" => name,
        scope => format!("{scope}:{name}"),
    };
    let (folder, below) = parts.get(at + 1..)?.split_first()?;
    let without_its_ending = || Some(below.join(":").strip_suffix(MARKDOWN)?.to_owned());
    let (kind, path, name) = match (*folder, below) {
        (SKILLS, [name, SKILL_FILE]) => (
            PieceKind::Skill,
            file.parent()?.to_path_buf(),
            scoped((*name).to_owned()),
        ),
        (SKILLS, [name]) if root.join(file).join(SKILL_FILE).is_file() => (
            PieceKind::Skill,
            file.to_path_buf(),
            scoped((*name).to_owned()),
        ),
        (COMMANDS, _) => (
            PieceKind::Skill,
            file.to_path_buf(),
            scoped(without_its_ending()?),
        ),
        (AGENTS, _) => {
            without_its_ending()?;
            let stem = file.file_stem()?.to_str()?.to_owned();
            (PieceKind::Agent, file.to_path_buf(), stem)
        }
        _ => return None,
    };
    Some(InItsFolder {
        kind,
        path,
        first_file: file.to_path_buf(),
        named_by_its_place: name,
    })
}

fn is_the_persons_own_too(skill: &str) -> bool {
    let Some(theirs) = lane::default_projects_dir()
        .as_deref()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
    else {
        return false;
    };
    let as_a_command = skill.replace(':', "/") + MARKDOWN;
    theirs.join(SKILLS).join(skill).join(SKILL_FILE).is_file()
        || theirs.join(COMMANDS).join(as_a_command).is_file()
}

impl RepoPieces {
    pub fn of(hand: &Hand<'_>) -> anyhow::Result<RepoPieces> {
        let root = hand.root().ok();
        RepoPieces::offered_in(root, hand.operator_checks(), hand.operator_jobs())
    }

    pub fn offered_in(
        root: Option<&Path>,
        owner_checks: &[OperatorCheck],
        owner_jobs: &[Run],
    ) -> anyhow::Result<RepoPieces> {
        let checks = owner_checks.iter().map(|check| NamedCommand {
            name: check.run.name.clone(),
            command: check.run.command.clone(),
        });
        let fixes = owner_checks.iter().filter_map(OperatorCheck::fix);
        let jobs = owner_jobs
            .iter()
            .chain(fixes.map(|fix| &fix.run))
            .map(|job| NamedCommand {
                name: job.name.clone(),
                command: job.command.clone(),
            });
        let tree = root.and_then(WorkTree::around);
        let mut found = RepoPieces {
            commands: Offered {
                checks: checks.collect(),
                jobs: jobs.collect(),
                inputs: Vec::new(),
            },
            kept_in_files: Vec::new(),
            shadowed_by_the_persons_own: Vec::new(),
            history_is_whole: true,
            checks: owner_checks.to_vec(),
            tracked: match &tree {
                Some(tree) => tree.tracked()?,
                None => BTreeSet::new(),
            },
            tree,
        };
        found.read_files()?;
        Ok(found)
    }

    pub fn the_one_asked_for(&self, asked: &Piece) -> Piece {
        let is_offered = |check: &&OperatorCheck| check.run.name == asked.name;
        let on_a_package = |check: &&OperatorCheck| check.is_asked_for_by(&asked.name);
        let mut checks = self.checks.iter();
        let found = (asked.kind == PieceKind::Check)
            .then(|| {
                checks
                    .clone()
                    .find(is_offered)
                    .or_else(|| checks.find(on_a_package))
            })
            .flatten();
        found.map_or_else(
            || asked.clone(),
            |check| Piece::new(PieceKind::Check, &check.run.name),
        )
    }

    fn read_files(&mut self) -> anyhow::Result<()> {
        let Some(tree) = &self.tree else {
            return Ok(());
        };
        let is_shallow = tree.git(&["rev-parse", "--is-shallow-repository"], None, None)?;
        self.history_is_whole = is_shallow.trim_ascii() != b"true";
        let root = tree.folder();
        for file in &self.tracked {
            let Some(found) = in_its_folder(root, file) else {
                continue;
            };
            let InItsFolder {
                kind,
                path,
                first_file,
                named_by_its_place: mut name,
            } = found;
            if kind == PieceKind::Agent {
                let whole = root.join(file);
                let Ok(text) = std::fs::read_to_string(&whole) else {
                    continue;
                };
                let (front, _) = instructions::split_front_matter(&text);
                name = front.and_then(|front| front.text(NAME)).unwrap_or(name);
            } else if is_the_persons_own_too(&name) {
                self.shadowed_by_the_persons_own.push(name);
                continue;
            }
            self.kept_in_files.push(Stands {
                piece: Piece::new(kind, &name),
                since: tree
                    .added_at(&first_file)
                    .with_context(|| format!("cannot tell when {} came", first_file.display()))?,
                path: Some(path),
            });
        }
        Ok(())
    }

    pub fn files_that_name(&self, name: &str) -> Vec<PathBuf> {
        let Some(tree) = &self.tree else {
            return Vec::new();
        };
        let quoted = quoted(name);
        self.tracked
            .iter()
            .filter(|file| {
                let is_of_tests = file
                    .iter()
                    .any(|part| OF_TESTS.iter().any(|test| part == *test));
                let may_define = file
                    .extension()
                    .is_some_and(|ending| HOLDS_A_DEFINITION.iter().any(|one| ending == *one));
                may_define && !is_of_tests
            })
            .filter(|file| {
                std::fs::read_to_string(tree.folder().join(file))
                    .is_ok_and(|text| text.contains(&quoted))
            })
            .cloned()
            .collect()
    }
}

pub(crate) fn quoted(name: &str) -> String {
    format!("\"{name}\"")
}
