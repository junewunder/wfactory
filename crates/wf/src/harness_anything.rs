use std::path::PathBuf;
use std::sync::LazyLock;

use serde::Serialize;

use crate::cli::HarnessAnythingAsked;
use crate::install::{OwnApp, OwnSettings, SkillFile};
use crate::output::{Output, Render};

const SKILL: &str = include_str!("../../../.agents/skills/harness-anything/SKILL.md");
const NAME: &str = "harness-anything";

pub static HELP: LazyLock<String> = LazyLock::new(|| {
    format!(
        "Give the output to an agent with a real task for the harness. It is a complete SKILL.md for a folder named {NAME}. With --json the same text is in skill. This works before setup, and without --install it writes nothing.\n\nWith --install every session of yours can find the skill, in any repository: it writes {NAME}/SKILL.md into the skills folder of your own Claude Code or Codex settings. That file holds the description, which an app shows its sessions, and has the agent print the rest from the wf of the repository it is in. So it stays right when wf is updated, and only a change of the description needs --install again. A copy of the whole skill in its place is replaced. A link, or a skill of another name, is left alone and named. Take it out by deleting the folder.\n\nWhat sessions do by hand, and what to use instead:\n\n{}",
        include_str!("../by-hand.txt")
    )
});

#[derive(Serialize)]
struct Skill {
    skill: &'static str,
}

impl Render for Skill {
    fn human(&self) -> String {
        self.skill.to_owned()
    }
}

#[derive(Serialize)]
#[serde(tag = "is", rename_all = "snake_case")]
enum Stands {
    Written,
    AlreadyThere,
    LeftALink { to: PathBuf },
    LeftAnother,
}

#[derive(Serialize)]
struct InAnApp {
    app: OwnApp,
    path: PathBuf,
    #[serde(flatten)]
    stands: Stands,
}

#[derive(Serialize)]
struct Installed {
    installed: Vec<InAnApp>,
}

impl Render for Installed {
    fn human(&self) -> String {
        let mut lines: String = self.installed.iter().map(InAnApp::line).collect();
        if self
            .installed
            .iter()
            .any(|one| matches!(one.stands, Stands::Written))
        {
            lines.push_str("Sessions started from now on find it.\n");
        }
        lines
    }
}

impl InAnApp {
    fn line(&self) -> String {
        let app = self.app.name();
        let path = self.path.display();
        match &self.stands {
            Stands::Written => format!("{app}: wrote {path}\n"),
            Stands::AlreadyThere => format!("{app}: {path} is up to date\n"),
            Stands::LeftALink { to } => format!(
                "{app}: left {path} alone, since it is a link to {}: delete the link and run this again to have wf keep the skill\n",
                to.display()
            ),
            Stands::LeftAnother => format!(
                "{app}: left {path} alone, since it is no skill named {NAME}: move it away and run this again\n"
            ),
        }
    }
}

fn is_this_skill(text: &str) -> bool {
    let (front, _) = instructions::split_front_matter(text);
    front.is_some_and(|fields| fields.is("name", NAME))
}

fn pointer() -> String {
    let front = SKILL.split_inclusive("---\n").take(2).collect::<String>();
    format!(
        "{front}\n# Harness Anything\n\nPrint the skill and follow it. It comes from wf itself, so it fits the version in use.\n\n1. In a repository with a harness of its own, run `<factory> {NAME}`, where `<factory>` is the project's command. Its instructions or its `.mcp.json` name it.\n2. Otherwise, or where that command does not know `{NAME}`, run `wf {NAME}`.\n3. Without wf, read https://github.com/junewunder/wfactory/blob/main/.agents/skills/{NAME}/SKILL.md\n\n`{NAME} --help` of either command lists what gets made by hand and the part of wf that does it.\n"
    )
}

fn installed(named: &[OwnApp]) -> anyhow::Result<Installed> {
    let text = pointer();
    let installed = OwnSettings::of_this_person()
        .skill_files(named, NAME)?
        .into_iter()
        .map(|SkillFile { app, path, link }| {
            let stands = if let Some(to) = link {
                Stands::LeftALink { to }
            } else {
                match crate::install::text_of(&path)? {
                    Some(held) if held == text => Stands::AlreadyThere,
                    Some(held) if !is_this_skill(&held) => Stands::LeftAnother,
                    held => {
                        crate::install::Edit::of_a_skill(app, &path, held, &text).make()?;
                        Stands::Written
                    }
                }
            };
            Ok(InAnApp { app, path, stands })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(Installed { installed })
}

pub fn answer(asked: &HarnessAnythingAsked, out: Output) -> anyhow::Result<()> {
    if asked.install {
        out.show(&installed(&asked.apps)?)
    } else {
        out.show_if_still_reading(&Skill { skill: SKILL })
    }
}
