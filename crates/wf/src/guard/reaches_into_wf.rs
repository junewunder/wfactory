mod calls;
mod printed;
mod services;

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Context;
use store::Store;
use tracker::{Tracker, UnitId};

use self::calls::{Cleaned, MovedRef, Reach, as_if_it_ran, reaches};
use self::services::{Ended, Is, may_take_in};
use super::{
    Advice, AfterTheCall, Answer, Asked, Example, Examples, Found, Guard, Pattern, RefusedUnlooked,
    WhatRan, where_it_is_or_would_be,
};
use crate::commands::DATABASE_FILE;
use crate::factories_here::{FactoriesHere, Listed};
use crate::first_look::work_tree::WorkTree;
use crate::hand::Hand;
use crate::hook::hearing::{Ask, Asking};
use crate::hook::{App, Event, Moment, Step, is_of_a_session_wf_started};
use crate::logging::STATE_DIR_NAME;
use crate::no_state::ChosenBy;
use crate::scratch::is_in_a_scratch_folder;
use crate::unit_stands::AskingSession;
use crate::update::UPDATES_DIR;

pub(crate) const NAME: &str = "reaches-into-wf";
const PROJECT_FOLDER_VAR: &str = "CLAUDE_PROJECT_DIR";
const NAMES_THE_STATE_DIR: &str = "WF_STATE_DIR";
const HOLD_LANES_TREES: [&str; 3] = [lane::WORK_DIR, lane::LANDING_DIR, lane::BASE_DIR];
const HOLD_TREES_WF_HANDS_OVER: [&str; 2] = [lane::OWN_WORK_DIR, UPDATES_DIR];
const LONGEST_TIME_TO_REFUSE: Duration = Duration::from_millis(200);
const SHARE_OF_THE_TIME_TO_REFUSE: u32 = 5;
const ONLY_WF: &str = "wf's own state, services and refs, and the work trees of its lanes, change only through wf: it counts on finding them as it left them.";
const THROUGH_ITS_COMMANDS: &str = "Read them as you like, and change them with the factory's own commands, such as job stop, down and tracker drop.";

pub(crate) fn guard() -> Guard {
    Guard {
        name: String::from(NAME),
        stops: Pattern::Where(may_reach_into_wf),
        answer: Answer::Refuse,
        advice: Advice {
            reason: String::from(ONLY_WF),
            instead: String::from(THROUGH_ITS_COMMANDS),
        },
        examples: Examples {
            stopped: [
                "systemctl --user stop wf-0a1b2c3d-36.service",
                "systemctl --user kill -s KILL wf-0a1b2c3d-36 wf-0a1b2c3d-37",
                "systemctl --user disable --now wf-keeper-0a1b2c3d.service",
                "systemctl --user stop 'wf-*'",
                "systemctl --user list-units 'wf-*' --plain | xargs systemctl --user stop",
                "git update-ref -d refs/wf/candidate/t12.a3",
                "git for-each-ref --format='%(refname)' refs/wf | xargs -n1 git update-ref -d",
                "git push origin :refs/wf/start/t12",
                "sqlite3 .wf/state.db \"update unit set state = 'done'\"",
                "sqlite3 .wf/state.db 'vacuum'",
                "rm -rf .wf/jobs/*",
                "find .wf/prompts -name '*.txt' -delete",
                "find .wf/jobs -name '*.out' -exec rm {} +",
                "find .wf/prompts -type f -exec rm {} \\;",
                "ls -d .wf/jobs/* | xargs rm",
                "git clean -fdx .wf",
                "echo x > .wf/work/unit-12-a1/README.md",
                "sed -i s/a/b/ .wf/work/unit-12-a1/src/lib.rs",
            ]
            .map(Example::runs)
            .into_iter()
            .chain([Example::edits(".wf/work/unit-12-a1/src/lib.rs")])
            .collect(),
            let_through: [
                "systemctl --user status wf-0a1b2c3d-36.service",
                "systemctl --user stop paper-feeder.service",
                "systemctl --host elsewhere stop wf-0a1b2c3d-36.service",
                "wfactory job stop 36",
                "wfactory down",
                "git for-each-ref refs/wf/",
                "git log refs/wf/candidate/t12.a3",
                "git update-ref refs/heads/topic HEAD",
                "git push origin topic",
                "sqlite3 -readonly .wf/state.db 'select id from unit'",
                "sqlite3 'file:.wf/state.db?mode=ro' 'select id from unit'",
                "sqlite3 notes.db \"update note set text = ''\"",
                "cat .wf/jobs/36.out",
                "find .wf/jobs -name '*.out' -exec grep -l failed {} +",
                "find .wf/jobs -name '*.out' | xargs cat",
                "git -c color.ui=false -C .wf/work/unit-12-a1 log",
                "git -C .wf/work/unit-12-a1 branch --show-current",
                "git clean -fd",
                "git clean -ndx",
                "git clean -fdx target",
                "cp .wf/state.db /a-copy/state.db",
                "ls .wf/work/unit-12-a1 > trees.txt",
                "echo 'systemctl --user stop wf-0a1b2c3d-36.service'",
                "git commit -m 'Say when to rm -rf .wf/jobs'",
            ]
            .map(Example::runs)
            .into_iter()
            .chain([Example::edits("src/lib.rs")])
            .collect(),
        },
        looks_again: Some(names_the_command_that_does_it),
        follows_commands: None,
        after_the_call: Some(AfterTheCall::Looks(tells_what_it_changed)),
        at_git: None,
    }
}

fn is_kept_by_some_factory(place: &Path) -> bool {
    place.ancestors().any(|above| {
        above.file_name().is_some_and(|name| name == STATE_DIR_NAME)
            || above.ends_with(crate::backup::WF_REFS)
            || above.join(DATABASE_FILE).exists()
    })
}

fn holds_a_state_dir(place: &Path) -> bool {
    let named = std::env::var_os(NAMES_THE_STATE_DIR);
    place.join(STATE_DIR_NAME).exists()
        || named.is_some_and(|dir| where_it_is_or_would_be(Path::new(&dir)).starts_with(place))
}

fn may_reach_into_wf(asked: &Asked<'_>) -> bool {
    let is_wfs = |reach: Reach| match reach {
        Reach::Service(_) | Reach::Ref(_) => true,
        Reach::Database(place) | Reach::Place(place) => is_kept_by_some_factory(&place),
        Reach::Cleaned(cleaned) => cleaned
            .covers()
            .any(|place| is_kept_by_some_factory(place) || holds_a_state_dir(place)),
    };
    with_the_state_dir_filled_in(asked, |asked| reaches(asked).into_iter().any(is_wfs))
}

fn with_the_state_dir_filled_in<T>(asked: &Asked<'_>, look: impl Fn(&Asked<'_>) -> T) -> T {
    let filled_in = asked
        .command()
        .zip(std::env::var(NAMES_THE_STATE_DIR).ok())
        .filter(|(command, _)| !command.contains(&format!("{NAMES_THE_STATE_DIR}=")))
        .and_then(|(command, dir)| {
            let filled_in = command
                .replace(&format!("${{{NAMES_THE_STATE_DIR}}}"), &dir)
                .replace(&format!("${NAMES_THE_STATE_DIR}"), &dir);
            (filled_in != command).then_some(filled_in)
        });
    let Some(command) = filled_in else {
        return look(asked);
    };
    as_if_it_ran(asked, &command, &asked.event.folder, &look).unwrap_or_else(|| look(asked))
}

struct Refused {
    reason: String,
    instead: String,
}

struct ThisFactory<'a> {
    event: &'a Event,
    answer_by: Option<Instant>,
    program: String,
    state_dir: Option<PathBuf>,
    repositories: Vec<String>,
    of: Option<String>,
    of_the_sessions_own: Option<String>,
    unit: Option<UnitId>,
    started_in: Option<PathBuf>,
}

fn store_in(state_dir: &Path) -> Option<Store> {
    Store::open_to_read(&state_dir.join(DATABASE_FILE)).ok()
}

fn named_in_services(store_id: &str) -> String {
    let prefix = jobs::name_prefix(store_id);
    let tail = prefix.strip_prefix(os::JOB_PREFIX).unwrap_or(&prefix);
    tail.trim_end_matches('-').to_owned()
}

fn named_in_services_of(state_dir: &Path) -> Option<String> {
    Some(named_in_services(&store_in(state_dir)?.id().to_string()))
}

impl<'a> ThisFactory<'a> {
    fn around(asked: &'a Asked<'_>, hand: &Hand<'_, ()>, needs_ids: bool) -> ThisFactory<'a> {
        let given = where_it_is_or_would_be(
            &std::path::absolute(hand.state_dir())
                .unwrap_or_else(|_| hand.state_dir().to_path_buf()),
        );
        let unit = asked
            .event
            .step
            .map(|step| step.unit)
            .or_else(|| Step::of_this_process().map(|step| step.unit));
        let is_of_wfs_own = unit.is_some() || is_of_a_session_wf_started();
        let variable = std::env::var_os(lane::WF_STATE_DIR);
        let is_the_sessions_choice = !is_of_wfs_own
            && ChosenBy::who_gave(hand.state_dir(), variable.as_deref()) == ChosenBy::Variable;
        let state_dir = if is_the_sessions_choice {
            crate::logging::state_dir(None)
                .ok()
                .map(|dir| where_it_is_or_would_be(&dir))
        } else {
            Some(given.clone())
        };
        let own = (state_dir.as_ref() != Some(&given)).then_some(given);
        let repositories = [state_dir.as_deref(), hand.root().ok()]
            .into_iter()
            .flatten()
            .filter_map(WorkTree::around)
            .map(|tree| tree.repository)
            .collect();
        let started_in = match asked.event.app {
            App::ClaudeCode => std::env::var_os(PROJECT_FOLDER_VAR).map(PathBuf::from),
            _ => Some(asked.event.folder.clone()),
        };
        let id_of = |dir: &Option<PathBuf>| {
            dir.as_deref()
                .filter(|_| needs_ids)
                .and_then(named_in_services_of)
        };
        ThisFactory {
            event: asked.event,
            answer_by: asked.answer_by,
            program: os::executable().map_or_else(
                |_| hand.offers.factory.clone(),
                |program| lane::shell_join(&[program.to_string_lossy().into_owned()]),
            ),
            of: id_of(&state_dir),
            of_the_sessions_own: id_of(&own),
            state_dir,
            repositories,
            unit,
            started_in: started_in.map(|folder| where_it_is_or_would_be(&folder)),
        }
    }

    fn refuses(&self, reach: &Reach) -> anyhow::Result<Option<Refused>> {
        match reach {
            Reach::Service(ended) => Ok(self.refuses_to_end(ended)),
            Reach::Ref(moved) => self.refuses_to_move(moved),
            Reach::Database(place) => Ok(self.refuses_to_change(place)?.map(|refused| {
                if refused.is_a_lanes {
                    return refused.refused;
                }
                Refused {
                    instead: format!(
                        "To read it, open it with sqlite3 -readonly. To change what it holds, use the factory's own commands, which `{} --help` lists.",
                        self.program
                    ),
                    ..refused.refused
                }
            })),
            Reach::Place(place) => Ok(self.refuses_to_change(place)?.map(|held| held.refused)),
            Reach::Cleaned(cleaned) => self.refuses_to_clean(cleaned),
        }
    }

    fn refuses_to_clean(&self, cleaned: &Cleaned) -> anyhow::Result<Option<Refused>> {
        let Some(state_dir) = &self.state_dir else {
            return Ok(None);
        };
        if cleaned.goes_over(state_dir).next().is_none() {
            return Ok(None);
        }
        let is_taken = if self.is_still_to_run() {
            let (cleaned, state_dir) = (cleaned.clone(), state_dir.clone());
            in_time_to_refuse(
                self.answer_by,
                Box::new(move || cleaned.takes_from(&state_dir, true)),
            )?
        } else {
            cleaned.takes_from(state_dir, false)?
        };
        Ok(is_taken.then(|| Refused {
            reason: format!(
                "This git clean takes ignored files, and with them files in this factory's state directory, {}, which only wf writes.",
                state_dir.display()
            ),
            instead: how_to_clean_beside(state_dir),
        }))
    }

    fn refuses_unlooked(&self, reach: &Reach) -> Option<Refused> {
        let state_dir = self.state_dir.as_deref()?;
        let Reach::Cleaned(cleaned) = reach else {
            return None;
        };
        let may_take_it = self.is_still_to_run()
            && cleaned.goes_over(state_dir).next().is_some()
            && !cleaned.spares_by_its_words(state_dir);
        may_take_it.then(|| Refused {
            reason: format!(
                "This git clean takes ignored files, and may take this factory's state directory, {}, which only wf writes: wf could not finish looking at what it removes.",
                state_dir.display()
            ),
            instead: how_to_clean_beside(state_dir),
        })
    }

    fn is_still_to_run(&self) -> bool {
        matches!(self.event.moment, Moment::BeforeTool(_))
    }

    fn refuses_to_end(&self, ended: &Ended) -> Option<Refused> {
        let program = &self.program;
        let ends_the_run = format!("`{program} down` ends the run with its lanes");
        match ended {
            Ended::One { of, .. } if Some(of) == self.of_the_sessions_own.as_ref() => None,
            Ended::One { unit, is, of } if Some(of) == self.of.as_ref() => {
                let (what, instead) = match is {
                    Is::Job(id) => (
                        format!("job {id} of this factory"),
                        format!("`{program} job stop {id}` stops that job, and {ends_the_run}."),
                    ),
                    Is::Keeper => (
                        String::from("the keeper of this factory's run"),
                        format!("{ends_the_run}, its keeper included."),
                    ),
                    Is::Planned(id) => (
                        format!("planned command {id} of this factory"),
                        format!("`{program} at cancel {id}` cancels it while it has not started."),
                    ),
                };
                Some(Refused {
                    reason: format!(
                        "{unit} is {what}. Ended past wf, it is gone while wf still counts it, or a keeper starts it again."
                    ),
                    instead,
                })
            }
            Ended::One { unit, is, of } => Some(of_another_factory(unit, *is, of)),
            Ended::AllThatBeginWith { pattern, literal } => {
                let takes_in =
                    |of: &Option<String>| of.as_ref().is_some_and(|of| may_take_in(literal, of));
                if takes_in(&self.of) {
                    return Some(Refused {
                        reason: format!(
                            "{pattern} takes in services of this factory: its lanes, their sessions and its jobs."
                        ),
                        instead: format!(
                            "`{program} job list` names the jobs, `{program} job stop ID` stops one, and {ends_the_run}."
                        ),
                    });
                }
                let is_only_wfs = literal.starts_with(os::JOB_PREFIX);
                (is_only_wfs && !takes_in(&self.of_the_sessions_own)).then(|| Refused {
                    reason: format!("{pattern} takes in services of another factory."),
                    instead: String::from(
                        "In that factory's checkout, use its own `job stop ID` or `down`.",
                    ),
                })
            }
            Ended::KnownOnlyWhenItRuns => Some(Refused {
                reason: String::from(
                    "This may end services of wf, and which ones is known only when it runs.",
                ),
                instead: format!(
                    "`{program} job list` names this factory's jobs, `{program} job stop ID` stops one, and {ends_the_run}."
                ),
            }),
        }
    }

    fn refuses_to_move(&self, moved: &MovedRef) -> anyhow::Result<Option<Refused>> {
        let name = moved.name.as_deref();
        if name.is_some_and(|name| name.starts_with(lane::LET_THROUGH_REFS)) {
            return Ok(None);
        }
        let Some(tree) = moved.folder.as_deref().and_then(WorkTree::around) else {
            return Ok(None);
        };
        if !self.repositories.contains(&tree.repository) {
            return Ok(None);
        }
        if let Some(name) = name.filter(|_| self.is_still_to_run() && !moved.is_on_a_remote) {
            let there = ["for-each-ref", "--count=1", "--format=%(refname)", name];
            if tree.git(&there, None, None)?.is_empty() {
                return Ok(None);
            }
        }
        let program = &self.program;
        let what = name.unwrap_or("A ref under refs/wf/");
        let instead = match name.and_then(lane::unit_of_ref) {
            Some(unit) => format!(
                "Leave it: wf removes it when it needs it no more. To give up unit {unit} for good, with its work: `{program} tracker drop {unit}`."
            ),
            None => format!(
                "Leave it: wf removes it when it needs it no more. To give up a unit for good, with its work: `{program} tracker drop ID`."
            ),
        };
        Ok(Some(Refused {
            reason: format!(
                "{what} is a ref of this factory's own, and may be all that keeps the work of a unit."
            ),
            instead,
        }))
    }

    fn refuses_to_change(&self, place: &Path) -> anyhow::Result<Option<Held>> {
        let Some(state_dir) = &self.state_dir else {
            return Ok(None);
        };
        let program = &self.program;
        let Ok(inside) = place.strip_prefix(state_dir) else {
            return Ok(self.is_a_file_of_a_wf_ref(place).then(|| Held {
                is_a_lanes: false,
                refused: Refused {
                    reason: format!("{} holds a ref of this factory's own.", place.display()),
                    instead: format!(
                        "Leave it: wf removes it when it needs it no more. To give up a unit for good, with its work: `{program} tracker drop ID`."
                    ),
                },
            }));
        };
        if self.is_where_the_session_started(place, state_dir) {
            return Ok(None);
        }
        let mut names = inside.components().filter_map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        });
        if is_in_a_scratch_folder(inside) {
            return Ok(None);
        }
        let (kind, tree) = (names.next(), names.next());
        if kind.is_some_and(|kind| HOLD_TREES_WF_HANDS_OVER.contains(&kind)) {
            return Ok(None);
        }
        let of_a_lane = kind
            .filter(|kind| HOLD_LANES_TREES.contains(kind))
            .and(tree)
            .and_then(lane::work_tree_of);
        let Some((unit, attempt)) = of_a_lane else {
            return Ok(Some(Held {
                is_a_lanes: false,
                refused: Refused {
                    reason: format!(
                        "{} is in this factory's state directory, {}, which only wf writes.",
                        place.display(),
                        state_dir.display()
                    ),
                    instead: format!(
                        "Reading there passes. Change what wf keeps with the factory's own commands, which `{program} --help` lists, and put files of your own in the folder that `{program} scratch new NAME` makes."
                    ),
                },
            }));
        };
        if self.works_on(unit, state_dir)? {
            return Ok(None);
        }
        Ok(Some(Held {
            is_a_lanes: true,
            refused: Refused {
                reason: format!(
                    "{} is in the work tree of attempt {attempt} of unit {unit}, which is another session's to change.",
                    place.display()
                ),
                instead: format!(
                    "Reading there passes. To have something changed there, tell the session that works on it: `{program} tracker tell {unit} TEXT`, or `{program} tracker note {unit} TEXT` when none runs. Make a change of your own in your own checkout."
                ),
            },
        }))
    }

    fn is_a_file_of_a_wf_ref(&self, place: &Path) -> bool {
        self.repositories.iter().any(|repository| {
            let refs = Path::new(repository).join(crate::backup::WF_REFS);
            place.starts_with(refs)
        })
    }

    fn is_where_the_session_started(&self, place: &Path, state_dir: &Path) -> bool {
        self.started_in
            .as_deref()
            .filter(|folder| folder.starts_with(state_dir))
            .and_then(WorkTree::around)
            .is_some_and(|tree| {
                let top = tree.folder();
                top != state_dir && top.starts_with(state_dir) && place.starts_with(top)
            })
    }

    fn works_on(&self, unit: UnitId, state_dir: &Path) -> anyhow::Result<bool> {
        if let Some(own) = self.unit {
            return Ok(own == unit);
        }
        let Some(mut store) = store_in(state_dir) else {
            return Ok(false);
        };
        let shown = Tracker::new(&mut store).show(unit);
        match shown {
            Ok((unit, _)) => AskingSession::of(self.event).works_on(&store, &unit),
            Err(_) => Ok(false),
        }
    }
}

fn how_to_clean_beside(state_dir: &Path) -> String {
    let name = state_dir.file_name().unwrap_or_default().to_string_lossy();
    format!(
        "Name what to clean, such as `git clean -fdx target`, or leave the state directory out: `git clean -fdx -e {name}`. With -X, -e does not leave it out."
    )
}

fn in_time_to_refuse<T: Send + 'static>(
    answer_by: Option<Instant>,
    look: Ask<T>,
) -> anyhow::Result<T> {
    let Some(answer_by) = answer_by else {
        return look();
    };
    let left = answer_by.saturating_duration_since(os::call_began());
    let to_refuse = LONGEST_TIME_TO_REFUSE.min(left / SHARE_OF_THE_TIME_TO_REFUSE);
    let limit = left.saturating_sub(to_refuse);
    let asking = Asking::all_at_once([(format!("{NAME} look"), look)], limit);
    let said = asking.said().pop().context("no look was started")?;
    said.answer
        .map_err(|failure| anyhow::anyhow!("the look at the call: {}", failure.why(limit)))
}

struct Held {
    is_a_lanes: bool,
    refused: Refused,
}

fn listed_as(of: &str) -> Option<Listed> {
    let all = FactoriesHere::of_this_process()?.all().ok()?;
    all.into_iter()
        .flatten()
        .find(|listed| named_in_services(&listed.store) == of)
}

fn of_another_factory(unit: &str, is: Is, of: &str) -> Refused {
    let does = match is {
        Is::Job(id) => format!("job stop {id}"),
        Is::Keeper => String::from("down"),
        Is::Planned(id) => format!("at cancel {id}"),
    };
    match listed_as(of) {
        Some(listed) => {
            let named = listed.factory.as_deref().unwrap_or("wf");
            let there = listed.repository.as_ref().unwrap_or(&listed.state_dir);
            Refused {
                reason: format!(
                    "{unit} is a service of another factory, {named}, whose state directory is {}.",
                    listed.state_dir.display()
                ),
                instead: format!(
                    "Leave it to those who run that factory. If it is yours to end, run `{named} {does}` in {}.",
                    there.display()
                ),
            }
        }
        None => Refused {
            reason: format!(
                "{unit} is a service of another factory, one that is not on this machine's list of factories."
            ),
            instead: format!(
                "If you started that factory, run its own `{does}` with the same WF_STATE_DIR. If its state is gone, ask the person to end the service."
            ),
        },
    }
}

struct Looked {
    advice: Option<Advice>,
    unfinished: Option<anyhow::Error>,
}

fn all_refused(asked: &Asked<'_>, hand: &Hand<'_, ()>) -> Looked {
    let reaches = with_the_state_dir_filled_in(asked, reaches);
    let needs_ids = reaches
        .iter()
        .any(|reach| matches!(reach, Reach::Service(_)));
    let this = ThisFactory::around(asked, hand, needs_ids);
    let (mut reasons, mut instead) = (Vec::new(), Vec::new());
    let mut said = BTreeSet::new();
    let mut unfinished = None;
    for reach in &reaches {
        let refused = this.refuses(reach).unwrap_or_else(|error| {
            unfinished.get_or_insert(error);
            this.refuses_unlooked(reach)
        });
        let Some(refused) = refused else {
            continue;
        };
        for (text, all) in [
            (refused.reason, &mut reasons),
            (refused.instead, &mut instead),
        ] {
            if said.insert(text.clone()) {
                all.push(text);
            }
        }
    }
    Looked {
        advice: (!reasons.is_empty()).then(|| Advice {
            reason: reasons.join("\n"),
            instead: instead.join("\n"),
        }),
        unfinished,
    }
}

fn names_the_command_that_does_it(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<Found>> {
    match all_refused(asked, hand) {
        Looked {
            advice: Some(advice),
            unfinished: Some(error),
        } => Err(RefusedUnlooked {
            advice,
            why: format!("{error:#}"),
        }
        .into()),
        Looked {
            unfinished: Some(error),
            ..
        } => Err(error),
        Looked { advice, .. } => Ok(advice.map(|advice| Found {
            answer: Answer::Refuse,
            advice,
        })),
    }
}

fn tells_what_it_changed(
    asked: &Asked<'_>,
    hand: &Hand<'_, ()>,
) -> anyhow::Result<Option<WhatRan>> {
    let Looked { advice, unfinished } = all_refused(asked, hand);
    if let Some(error) = unfinished {
        return Err(error);
    }
    Ok(advice.map(|Advice { reason, instead }| WhatRan {
        happened: format!("This reached past wf into what only wf changes. {reason}"),
        undo: String::from(
            "Do not repair it by hand: see what the factory's own status says, and tell the person what this changed.",
        ),
        next_time: instead,
    }))
}

#[cfg(test)]
mod tests;
