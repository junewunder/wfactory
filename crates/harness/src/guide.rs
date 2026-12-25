use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use guides::{ForUnits, Given, Guide};
use serde::{Serialize, Serializer};
use store::Store;
use wf::hook::Step;
use wf::{Cx, Gathered, Hand, Stop, Tracker, Workspace, anyhow};

use crate::intake::Assignment;
use crate::{offered, second_arm};

pub const OBSERVED: &str = "guides-called-for";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Moment {
    Never,
    UpFront,
    Cue,
    Edit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Placed {
    pub guide: &'static Guide,
    pub moment: Moment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guides(Vec<Placed>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalledFor {
    guide: &'static Guide,
    file: Gathered,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Offer {
    pub name: &'static str,
    pub text: String,
}

const FILES: &[(&str, &str)] = &[(
    "guides/machine-first.md",
    include_str!("../../../guides/machine-first.md"),
)];

static GUIDES: LazyLock<Vec<Guide>> = LazyLock::new(|| {
    FILES
        .iter()
        .filter_map(|(file, text)| Guide::read(Path::new(file), text).ok())
        .collect()
});

fn file_name(guide: &Guide) -> String {
    format!("{}.md", guide.name)
}

fn is_called_for_by(guide: &Guide, assignment: &Assignment) -> bool {
    let discussion = assignment.comments.iter().map(|it| it.body.as_str());
    let own = [assignment.title.as_str(), assignment.body.as_str()];
    guide.has_its_words_in(own.into_iter().chain(discussion))
}

pub struct Docs;

impl guides::Docs for Docs {
    const FILES: &'static [&'static str] = &["docs/**/*.md"];
}

pub struct ByArm;

impl ForUnits for ByArm {
    fn given_in(step: &Step, hand: &Hand<'_, ()>) -> anyhow::Result<Given> {
        if offered::session(hand.state_dir(), step.effect)?.is_none() {
            return Ok(Given::Only(BTreeSet::new()));
        }
        let mut store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
        let (unit, _) = Tracker::new(&mut store).show(step.unit)?;
        let arm = second_arm::arm_of(hand.state_dir(), &unit)?
            .map_err(|unknown| anyhow::anyhow!(unknown.in_a_payload()))?;
        let on_edit = arm.guides.at(Moment::Edit);
        Ok(Given::Only(on_edit.map(|it| it.name.clone()).collect()))
    }
}

impl Guides {
    pub fn all_at(moment: Moment) -> Guides {
        Guides(
            GUIDES
                .iter()
                .map(|guide| Placed { guide, moment })
                .collect(),
        )
    }

    pub fn place(&mut self, name: &str, moment: Moment) -> Result<(), String> {
        let known = self.0.iter().map(|placed| placed.guide.name.as_str());
        let known = known.collect::<Vec<_>>().join(", ");
        match self.0.iter_mut().find(|placed| placed.guide.name == name) {
            None => Err(format!("it has no guide {name:?}; its guides: {known}")),
            Some(placed) if placed.moment != Moment::Never => Err(format!(
                "it already offers the guide {name:?}: give each guide one moment"
            )),
            Some(placed) => {
                placed.moment = moment;
                Ok(())
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Placed> {
        self.0.iter()
    }

    pub fn at(&self, moment: Moment) -> impl Iterator<Item = &'static Guide> {
        self.0
            .iter()
            .filter(move |placed| placed.moment == moment)
            .map(|placed| placed.guide)
    }

    pub fn given(&self) -> impl Iterator<Item = &Placed> {
        self.0
            .iter()
            .filter(|placed| placed.moment != Moment::Never)
    }

    pub fn offer_nothing(&self) -> bool {
        self.given().next().is_none()
    }

    pub fn offered(&self, called_for: &[CalledFor]) -> Vec<Offer> {
        self.0
            .iter()
            .filter_map(|Placed { guide, moment }| {
                let text = match moment {
                    Moment::Never | Moment::Edit => return None,
                    Moment::UpFront => guide.body.clone(),
                    Moment::Cue => {
                        let CalledFor { file, .. } =
                            called_for.iter().find(|called| called.guide == *guide)?;
                        format!(
                            "{} If so, read `{}` first.",
                            guide.cue,
                            file.relative_path().display()
                        )
                    }
                };
                Some(Offer {
                    name: &guide.name,
                    text,
                })
            })
            .collect()
    }

    pub fn called_for_with<E>(
        &self,
        file: impl Fn(&str) -> Result<Gathered, E>,
    ) -> Result<Vec<CalledFor>, E> {
        self.at(Moment::Cue)
            .map(|guide| {
                let file = file(&file_name(guide))?;
                Ok(CalledFor { guide, file })
            })
            .collect()
    }

    pub fn gather_called_for(
        &self,
        cx: &mut Cx<'_>,
        workspace: &Workspace,
        issue: &Gathered,
    ) -> Result<Vec<CalledFor>, Stop> {
        let cued: Vec<&'static Guide> = self.at(Moment::Cue).collect();
        if cued.is_empty() {
            return Ok(Vec::new());
        }
        let names: Vec<String> = cx.observe(workspace, OBSERVED, |tree| {
            let assignment = Assignment::read(&tree.path.join(issue.relative_path()))?;
            Ok::<_, String>(
                cued.iter()
                    .filter(|guide| is_called_for_by(guide, &assignment))
                    .map(|guide| guide.name.clone())
                    .collect(),
            )
        })?;
        cued.into_iter()
            .filter(|guide| names.contains(&guide.name))
            .map(|guide| {
                let file = cx.gather(workspace, &file_name(guide), |_| {
                    Ok::<_, String>(guide.body.clone())
                })?;
                Ok(CalledFor { guide, file })
            })
            .collect()
    }
}

impl Serialize for Guides {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.given())
    }
}

#[cfg(test)]
pub(crate) mod tests;
