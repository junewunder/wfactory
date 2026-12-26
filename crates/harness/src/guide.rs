use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use guides::{ForUnits, Given, Guide};
use serde::{Deserialize, Serialize, Serializer};
use store::Store;
use wf::hook::Step;
use wf::{Cx, Gathered, Hand, Stop, Tracker, Workspace, anyhow};

use crate::intake::Assignment;
use crate::{offered, retired, second_arm};

pub const OBSERVED: &str = "guides-and-their-text-called-for";
pub const OWN_CUE: &str =
    "at its own cue: the first edit, read or command it is about, or its words in the issue";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Moment {
    Never,
    UpFront,
    Cue,
    Edit,
    OwnCue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HeldOut {
    pub guide: &'static str,
    pub why: &'static str,
    pub until_closed: &'static str,
}

pub const HELD_OUT: &[HeldOut] = &[HeldOut {
    guide: "machine-first",
    why: "the experiment that measures when to give it needs a baseline that does not move",
    until_closed: "junewunder/wfactory#654",
}];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Placed {
    pub guide: &'static Guide,
    pub moment: Moment,
    #[serde(skip)]
    pub held_out: Option<HeldOut>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guides {
    placed: Vec<Placed>,
    others: Moment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalledFor {
    name: String,
    cue: String,
    file: Gathered,
}

#[derive(Serialize, Deserialize)]
struct Text {
    name: String,
    cue: String,
    body: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Offer {
    pub name: String,
    pub text: String,
}

const FILES: &[(&str, &str)] = &[
    (
        "guides/machine-first.md",
        include_str!("../../../guides/machine-first.md"),
    ),
    (
        "guides/factory-in-a-test.md",
        include_str!("../../../guides/factory-in-a-test.md"),
    ),
    (
        "guides/log-schema.md",
        include_str!("../../../guides/log-schema.md"),
    ),
    (
        "guides/unit-program.md",
        include_str!("../../../guides/unit-program.md"),
    ),
];

static GUIDES: LazyLock<Vec<Guide>> = LazyLock::new(|| {
    FILES
        .iter()
        .filter_map(|(file, text)| Guide::read(Path::new(file), text).ok())
        .collect()
});

fn file_name(name: &str) -> String {
    format!("{name}.md")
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
    const RETIRED_ONES_ARE_KEPT_IN: Option<&'static str> = Some(retired::LIST);

    fn given_in(step: &Step, hand: &Hand<'_, ()>) -> anyhow::Result<Given> {
        if offered::session(hand.state_dir(), step.effect)?.is_none() {
            return Ok(Given::Only(BTreeSet::new()));
        }
        let mut store = Store::open_to_read(&hand.state_dir().join(wf::DATABASE_FILE))?;
        let (unit, _) = Tracker::new(&mut store).show(step.unit)?;
        let arm = second_arm::arm_of(hand.state_dir(), &unit)?
            .map_err(|unknown| anyhow::anyhow!(unknown.in_a_payload()))?;
        Ok(arm.guides.given_by_the_hook())
    }
}

impl Guides {
    pub fn all_at(moment: Moment) -> Guides {
        let placed = GUIDES.iter().map(|guide| Placed {
            guide,
            moment,
            held_out: None,
        });
        Guides {
            placed: placed.collect(),
            others: Moment::Never,
        }
    }

    pub fn at_their_own_cues_but(held_out: &[HeldOut]) -> Guides {
        let mut guides = Guides::all_at(Moment::OwnCue);
        guides.others = Moment::OwnCue;
        for placed in &mut guides.placed {
            placed.held_out = held_out
                .iter()
                .find(|held| held.guide == placed.guide.name)
                .copied();
            if placed.held_out.is_some() {
                placed.moment = Moment::Never;
            }
        }
        guides
    }

    pub fn none_given(&self) -> Guides {
        let placed = self.placed.iter().map(|placed| Placed {
            guide: placed.guide,
            moment: Moment::Never,
            held_out: None,
        });
        Guides {
            placed: placed.collect(),
            others: Moment::Never,
        }
    }

    pub fn place(&mut self, name: &str, moment: Moment) -> Result<(), String> {
        let known = self.placed.iter().map(|placed| placed.guide.name.as_str());
        let known = known.collect::<Vec<_>>().join(", ");
        match self
            .placed
            .iter_mut()
            .find(|placed| placed.guide.name == name)
        {
            None => Err(format!("it has no guide {name:?}; its guides: {known}")),
            Some(placed) if !matches!(placed.moment, Moment::Never | Moment::OwnCue) => Err(
                format!("it already offers the guide {name:?}: give each guide one moment"),
            ),
            Some(placed) => {
                placed.moment = moment;
                placed.held_out = None;
                Ok(())
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Placed> {
        self.placed.iter()
    }

    pub fn others(&self) -> Moment {
        self.others
    }

    pub fn at(&self, moment: Moment) -> impl Iterator<Item = &'static Guide> {
        self.placed
            .iter()
            .filter(move |placed| placed.moment == moment)
            .map(|placed| placed.guide)
    }

    pub fn given(&self) -> impl Iterator<Item = &Placed> {
        self.placed
            .iter()
            .filter(|placed| placed.moment != Moment::Never)
    }

    pub fn offer_nothing(&self) -> bool {
        self.given().next().is_none() && self.others == Moment::Never
    }

    fn moment_of(&self, name: &str) -> Moment {
        self.placed
            .iter()
            .find(|placed| placed.guide.name == name)
            .map_or(self.others, |placed| placed.moment)
    }

    fn given_by_the_hook(&self) -> Given {
        let (by_the_hook, not): (Vec<&Placed>, Vec<&Placed>) = self
            .placed
            .iter()
            .partition(|placed| matches!(placed.moment, Moment::Edit | Moment::OwnCue));
        let names = |placed: Vec<&Placed>| placed.iter().map(|it| it.guide.name.clone()).collect();
        match self.others {
            Moment::OwnCue => Given::AllBut(names(not)),
            Moment::Never | Moment::UpFront | Moment::Cue | Moment::Edit => {
                Given::Only(names(by_the_hook))
            }
        }
    }

    pub fn offered(&self, called_for: &[CalledFor]) -> Vec<Offer> {
        let up_front = self.at(Moment::UpFront).map(|guide| Offer {
            name: guide.name.clone(),
            text: guide.body.clone(),
        });
        let cued = called_for
            .iter()
            .filter(|called| matches!(self.moment_of(&called.name), Moment::Cue | Moment::OwnCue))
            .map(|CalledFor { name, cue, file }| Offer {
                name: name.clone(),
                text: format!(
                    "{cue} If so, read `{}` first.",
                    file.relative_path().display()
                ),
            });
        up_front.chain(cued).collect()
    }

    pub fn called_for_with<E>(
        &self,
        file: impl Fn(&str) -> Result<Gathered, E>,
    ) -> Result<Vec<CalledFor>, E> {
        self.at(Moment::Cue)
            .map(|guide| {
                Ok(CalledFor {
                    name: guide.name.clone(),
                    cue: guide.cue.clone(),
                    file: file(&file_name(&guide.name))?,
                })
            })
            .collect()
    }

    pub fn gather_called_for(
        &self,
        cx: &mut Cx<'_>,
        workspace: &Workspace,
        issue: &Gathered,
    ) -> Result<Vec<CalledFor>, Stop> {
        if self.others != Moment::OwnCue && self.at(Moment::Cue).next().is_none() {
            return Ok(Vec::new());
        }
        let texts = cx.observe_unless_begun_without(workspace, OBSERVED, Vec::new(), |tree| {
            let assignment = Assignment::read(&tree.path.join(issue.relative_path()))?;
            self.texts_called_for_by(&assignment, &tree.path)
        })?;
        texts
            .into_iter()
            .map(|Text { name, cue, body }| {
                let file = cx.gather(workspace, &file_name(&name), |_| Ok::<_, String>(body))?;
                Ok(CalledFor { name, cue, file })
            })
            .collect()
    }

    fn texts_called_for_by(
        &self,
        assignment: &Assignment,
        checkout: &Path,
    ) -> Result<Vec<Text>, String> {
        let in_the_checkout = if self.others == Moment::OwnCue {
            guides::in_checkout(checkout)
                .map_err(|error| format!("{error:#}"))?
                .guides
        } else {
            Vec::new()
        };
        let at_their_own = in_the_checkout
            .iter()
            .filter(|guide| self.moment_of(&guide.name) == Moment::OwnCue);
        let mut names = BTreeSet::new();
        Ok(self
            .at(Moment::Cue)
            .map(|guide| -> &Guide { guide })
            .chain(at_their_own)
            .filter(|guide| is_called_for_by(guide, assignment))
            .filter(|guide| names.insert(guide.name.as_str()))
            .map(|guide| Text {
                name: guide.name.clone(),
                cue: guide.cue.clone(),
                body: guide.body.clone(),
            })
            .collect())
    }
}

#[derive(Serialize)]
#[serde(untagged)]
enum Hashed<'a> {
    Placed(&'a Placed),
    Others {
        every_other_guide_of_the_checkout: Moment,
        but: Vec<&'a str>,
    },
}

impl Serialize for Guides {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let others = (self.others != Moment::Never).then(|| Hashed::Others {
            every_other_guide_of_the_checkout: self.others,
            but: self.at(Moment::Never).map(|it| it.name.as_str()).collect(),
        });
        serializer.collect_seq(self.given().map(Hashed::Placed).chain(others))
    }
}

#[cfg(test)]
pub(crate) mod tests;
