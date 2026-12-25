use anyhow::{Context, bail};
use lane::{LookOutside, LookedForLanding};
use machines::unit::Event;
use serde::Serialize;
use tracker::{ItsLanding, Tracker, Unit, UnitId};

use super::units::describe;
use crate::commands::{Call, open_store};
use crate::output::Render;

const GITHUB_CANNOT_TELL: &str =
    "GitHub could not be asked whether a pull request of it was merged";

pub(super) fn done(id: UnitId, note: &str, on_my_word: bool, call: Call<'_>) -> anyhow::Result<()> {
    let mut store = open_store(call.state_dir, call.now)?;
    let stands = tracker::carried_unit(store.sql()?, id)?;
    machines::step(stands.unit.state, Event::Settle)
        .map_err(tracker::Error::Illegal)
        .with_context(|| {
            format!(
                "unit {id} is {}, and only a stuck or parked unit is marked done",
                stands.unit.state
            )
        })?;
    let tries = tracker::last_tries_to_land(store.sql()?, id)?;
    let looked = look(&stands, &tries, call);
    let mut tracker = Tracker::new(&mut store).acting(call.acting);
    let (unit, landed, no_proof) = match looked {
        Ok(LookedForLanding::Found(landing)) => (
            tracker.settle(id, &landing, note, call.now)?,
            Some(landing),
            None,
        ),
        without if on_my_word => (
            tracker.vouch(id, note, call.now)?,
            None,
            Some(match without {
                Err(error) => format!("wf could not look for proof that it landed: {error:#}"),
                Ok(LookedForLanding::NotOnTheBranchAndGitHubCannotTell(error)) => format!(
                    "{}, and {GITHUB_CANNOT_TELL}: {error}",
                    not_on_the_branch(&tries)
                ),
                Ok(_) => String::from("wf found no proof that it landed"),
            }),
        ),
        Ok(LookedForLanding::NotOnTheBranchAndGitHubCannotTell(error)) => {
            return Err(anyhow::Error::new(error).context(format!(
                "unit {id} stays {}: {}, and {GITHUB_CANNOT_TELL}. If its change has landed, or needs no landing, --on-my-word marks it done",
                stands.unit.state,
                not_on_the_branch(&tries)
            )));
        }
        Ok(LookedForLanding::NotFound) => bail!(
            "unit {id} stays {}: wf found no merged pull request of it, and {}. If its change has landed another way, or needs no landing, --on-my-word marks it done",
            stands.unit.state,
            not_on_the_branch(&tries)
        ),
        Err(error) => {
            return Err(error.context(format!(
                "unit {id} stays {}: wf could not look for proof that it landed. --on-my-word marks it done without",
                stands.unit.state
            )));
        }
    };
    call.out.show(&Done {
        unit,
        landed,
        no_proof,
    })
}

fn look(
    stands: &tracker::CarriedUnit,
    tries: &[ItsLanding],
    call: Call<'_>,
) -> anyhow::Result<LookedForLanding> {
    let factory = call.factory.drafts.context(
        "this command knows no factory checkout to look in: run the factory's own command from its checkout",
    )?;
    Ok(LookOutside::new(&factory.gh, &factory.repo)?.landed(stands, tries)?)
}

fn not_on_the_branch(tries: &[ItsLanding]) -> String {
    match tries {
        [] => String::from("it handed off no commit that could be on the branch"),
        tries => format!(
            "the branch holds no change of its own from {}, which it last tried to land",
            tries
                .iter()
                .map(|tried| tried.commit.as_str())
                .collect::<Vec<_>>()
                .join(" or ")
        ),
    }
}

#[derive(Debug, Serialize)]
struct Done {
    #[serde(flatten)]
    unit: Unit,
    #[serde(skip_serializing_if = "Option::is_none")]
    landed: Option<ItsLanding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    no_proof: Option<String>,
}

impl Render for Done {
    fn human(&self) -> String {
        let mut lines = vec![describe(&self.unit)];
        lines.extend(self.landed.iter().map(ItsLanding::to_string));
        lines.extend(
            self.no_proof
                .iter()
                .map(|why| format!("done on your word: {why}")),
        );
        lines.join("\n")
    }
}
