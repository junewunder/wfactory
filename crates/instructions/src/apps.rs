use crate::paths::{below, file_name, inside, parent};
use crate::{App, Part};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Named(&'static str),
    Under {
        folder: &'static str,
        extension: &'static str,
    },
    SkillsIn {
        folder: &'static str,
        at_any_depth: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadAs {
    Instructions,
    InsteadOf {
        others: &'static [&'static str],
        others_at_the_top_too: bool,
    },
    ClaudeRule,
    CursorRule,
    Command,
    Skill,
    Nothing(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BelowTheTop {
    WorkingInFolder,
    StartedInFolder,
    NotRead,
}

pub struct Row {
    pub place: Place,
    pub read_as: ReadAs,
    pub below_the_top: BelowTheTop,
}

pub enum KeptFromTheModel {
    WhenTrue(&'static str),
    WhenFalseIn {
        file: &'static str,
        key: &'static str,
    },
}

pub struct AppRules {
    pub app: App,
    pub follows_imports: bool,
    pub drops_block_comments: bool,
    pub reads_a_linked_file_once: bool,
    pub reads_at_most_bytes: Option<usize>,
    pub shows_of_a_skill: Part,
    pub description_at_most_chars: Option<usize>,
    pub skill_needs_a_description: bool,
    pub skill_paths: &'static [&'static str],
    pub skill_kept_from_the_model: KeptFromTheModel,
    pub rows: &'static [Row],
}

const fn row(place: Place, read_as: ReadAs, below_the_top: BelowTheTop) -> Row {
    Row {
        place,
        read_as,
        below_the_top,
    }
}

const fn skills(folder: &'static str, at_any_depth: bool, below_the_top: BelowTheTop) -> Row {
    let place = Place::SkillsIn {
        folder,
        at_any_depth,
    };
    row(place, ReadAs::Skill, below_the_top)
}

const fn under(folder: &'static str, extension: &'static str) -> Place {
    Place::Under { folder, extension }
}

const ONLY_WITHOUT_CLAUDE_MD: ReadAs = ReadAs::InsteadOf {
    others: &["CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md"],
    others_at_the_top_too: true,
};

pub const APPS: &[AppRules] = &[
    AppRules {
        app: App::ClaudeCode,
        follows_imports: true,
        drops_block_comments: true,
        reads_a_linked_file_once: true,
        reads_at_most_bytes: None,
        shows_of_a_skill: Part::Description,
        description_at_most_chars: Some(1536),
        skill_needs_a_description: false,
        skill_paths: &["paths"],
        skill_kept_from_the_model: KeptFromTheModel::WhenTrue("disable-model-invocation"),
        rows: &[
            skills(".claude/skills", false, BelowTheTop::WorkingInFolder),
            row(
                under(".claude/commands", "md"),
                ReadAs::Command,
                BelowTheTop::NotRead,
            ),
            row(
                under(".claude/rules", "md"),
                ReadAs::ClaudeRule,
                BelowTheTop::WorkingInFolder,
            ),
            row(
                Place::Named(".claude/CLAUDE.md"),
                ReadAs::Instructions,
                BelowTheTop::WorkingInFolder,
            ),
            row(
                Place::Named("CLAUDE.md"),
                ReadAs::Instructions,
                BelowTheTop::WorkingInFolder,
            ),
            row(
                Place::Named("CLAUDE.local.md"),
                ReadAs::Instructions,
                BelowTheTop::WorkingInFolder,
            ),
            row(
                Place::Named(".claude/AGENTS.md"),
                ONLY_WITHOUT_CLAUDE_MD,
                BelowTheTop::WorkingInFolder,
            ),
            row(
                Place::Named(".agents/AGENTS.md"),
                ReadAs::Nothing("Claude Code reads nothing in .agents"),
                BelowTheTop::NotRead,
            ),
            row(
                Place::Named("AGENTS.md"),
                ONLY_WITHOUT_CLAUDE_MD,
                BelowTheTop::WorkingInFolder,
            ),
        ],
    },
    AppRules {
        app: App::Codex,
        follows_imports: false,
        drops_block_comments: false,
        reads_a_linked_file_once: true,
        reads_at_most_bytes: Some(32 * 1024),
        shows_of_a_skill: Part::NameAndPath,
        description_at_most_chars: None,
        skill_needs_a_description: true,
        skill_paths: &[],
        skill_kept_from_the_model: KeptFromTheModel::WhenFalseIn {
            file: "agents/openai.yaml",
            key: "allow_implicit_invocation",
        },
        rows: &[
            skills(".agents/skills", true, BelowTheTop::StartedInFolder),
            skills(".codex/skills", true, BelowTheTop::StartedInFolder),
            row(
                Place::Named("AGENTS.override.md"),
                ReadAs::Instructions,
                BelowTheTop::StartedInFolder,
            ),
            row(
                Place::Named("AGENTS.md"),
                ReadAs::InsteadOf {
                    others: &["AGENTS.override.md"],
                    others_at_the_top_too: false,
                },
                BelowTheTop::StartedInFolder,
            ),
        ],
    },
    AppRules {
        app: App::Cursor,
        follows_imports: false,
        drops_block_comments: false,
        reads_a_linked_file_once: false,
        reads_at_most_bytes: None,
        shows_of_a_skill: Part::Description,
        description_at_most_chars: None,
        skill_needs_a_description: false,
        skill_paths: &["paths", "globs"],
        skill_kept_from_the_model: KeptFromTheModel::WhenTrue("disable-model-invocation"),
        rows: &[
            skills(".cursor/skills", true, BelowTheTop::WorkingInFolder),
            skills(".agents/skills", true, BelowTheTop::WorkingInFolder),
            skills(".claude/skills", true, BelowTheTop::NotRead),
            skills(".codex/skills", true, BelowTheTop::NotRead),
            row(
                under(".cursor/rules", "mdc"),
                ReadAs::CursorRule,
                BelowTheTop::WorkingInFolder,
            ),
            row(
                under(".cursor/rules", "md"),
                ReadAs::Nothing("Cursor reads only .mdc files in .cursor/rules"),
                BelowTheTop::NotRead,
            ),
            row(
                Place::Named("AGENTS.md"),
                ReadAs::Instructions,
                BelowTheTop::WorkingInFolder,
            ),
            row(
                Place::Named("CLAUDE.md"),
                ReadAs::Instructions,
                BelowTheTop::NotRead,
            ),
            row(
                Place::Named(".cursorrules"),
                ReadAs::Instructions,
                BelowTheTop::NotRead,
            ),
        ],
    },
];

impl AppRules {
    pub fn row_for<'path>(&self, path: &'path str) -> Option<(&'static Row, &'path str)> {
        self.rows
            .iter()
            .find_map(|row| Some((row, row.place.folder_holding(path)?)))
    }
}

impl Place {
    fn folder_holding<'path>(&self, path: &'path str) -> Option<&'path str> {
        match self {
            Place::Named(name) => match path.strip_suffix(name)? {
                "" => Some(""),
                folder => folder.strip_suffix('/'),
            },
            Place::Under { folder, extension } => {
                let base = folder_above(path, folder)?;
                let has_it = file_name(path)
                    .rsplit_once('.')
                    .is_some_and(|(_, found)| found == *extension);
                has_it.then_some(base)
            }
            Place::SkillsIn { folder, .. } => {
                let base = folder_above(path, folder)?;
                path.ends_with(".md").then_some(base)
            }
        }
    }

    pub fn name(&self) -> Option<&'static str> {
        match self {
            Place::Named(name) => Some(name),
            Place::Under { .. } | Place::SkillsIn { .. } => None,
        }
    }

    pub fn is_a_skill(&self, base: &str, path: &str) -> bool {
        let Place::SkillsIn {
            folder,
            at_any_depth,
        } = self
        else {
            return false;
        };
        let holder = below(parent(path), &inside(base, folder));
        file_name(path) == SKILL_FILE
            && holder.is_some_and(|name| *at_any_depth || !name.contains('/'))
    }
}

pub const SKILL_FILE: &str = "SKILL.md";

fn folder_above<'path>(path: &'path str, folder: &str) -> Option<&'path str> {
    if below(path, folder).is_some() {
        return Some("");
    }
    path.find(&format!("/{folder}/")).map(|at| &path[..at])
}
