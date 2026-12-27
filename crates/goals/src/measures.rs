use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Serialize;
use wf::{Merges, Timestamp, Tracker, UnitId, anyhow};

use crate::free_text::Places;
use crate::gate_passes::{GatePass, gate_passes};
use crate::grouped::Goals;
use crate::listing::Listing;
use crate::owner_view::{Judged, OnGoal, OwnerViews};
use crate::work::{MergedBy, UnitWork, Work, merged_by, opened};

const MOST_NAMED: usize = 3;
const NOT_SEEN: &str = "the operator has not looked at the goal since the issue last landed";
const NOT_SEEN_SINCE_CORRECTED: &str =
    "the operator corrected the goal after the issue landed and has not seen it since";
const GOAL_ELSEWHERE: &str =
    "the goal is in another repo, and the operator's view is kept only for goals in this one";
const NOT_LISTED: &str =
    "the issue is not in the list the last goals refresh kept, so its goal is not known";
const MERGER_NOT_RECORDED: &str =
    "the journal does not say who had to merge the issue's pull request";
const NOT_NAMED: &str = "the correction does not name its mistake";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    Of,
    Over,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Counted {
    pub count: usize,
    pub what: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unknown {
    pub count: usize,
    pub why: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Repeated {
    pub mistake: String,
    pub goals: BTreeSet<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Named {
    pub title: String,
    pub unit: UnitId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Measure {
    name: &'static str,
    counted: Option<usize>,
    relation: Relation,
    over: usize,
    over_what: &'static str,
    parts: Vec<Counted>,
    unknown: Vec<Unknown>,
    recent: Vec<Named>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repeated: Option<Vec<Repeated>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Measures {
    pub repo: String,
    pub read_at: Timestamp,
    pub since: Option<Timestamp>,
    pub measures: Vec<Measure>,
}

#[derive(Debug, Default)]
struct Unknowns(BTreeMap<&'static str, usize>);

impl Unknowns {
    fn add(&mut self, why: &'static str) {
        *self.0.entry(why).or_default() += 1;
    }

    fn listed(self) -> Vec<Unknown> {
        self.0
            .into_iter()
            .map(|(why, count)| Unknown { count, why })
            .collect()
    }
}

impl Measure {
    fn new(
        name: &'static str,
        parts: Vec<Counted>,
        relation: Relation,
        (over, over_what): (usize, &'static str),
        unknown: Unknowns,
    ) -> Measure {
        let judged = over > 0;
        Measure {
            name,
            counted: judged.then(|| parts.iter().map(|part| part.count).sum()),
            relation,
            over,
            over_what,
            parts: if judged { parts } else { Vec::new() },
            unknown: unknown.listed(),
            repeated: None,
            recent: Vec::new(),
        }
    }

    fn naming(self, mut found: Vec<(i64, Named)>) -> Measure {
        found.sort_by_key(|(at, named)| Reverse((*at, named.unit)));
        Measure {
            recent: found
                .into_iter()
                .map(|(_, named)| named)
                .take(MOST_NAMED)
                .collect(),
            ..self
        }
    }

    pub fn counted(&self) -> Option<(usize, usize)> {
        self.counted.map(|counted| (counted, self.over))
    }

    pub fn parts(&self) -> &[Counted] {
        &self.parts
    }

    pub fn unknown(&self) -> &[Unknown] {
        &self.unknown
    }

    pub fn repeated(&self) -> &[Repeated] {
        self.repeated.as_deref().unwrap_or_default()
    }

    pub fn recent(&self) -> &[Named] {
        &self.recent
    }

    pub fn human(&self) -> String {
        let relation = match self.relation {
            Relation::Of => "of",
            Relation::Over => "over",
        };
        let figure = match self.counted {
            Some(counted) => format!("{counted} {relation} {} {}", self.over, self.over_what),
            None if self.over == 0 => format!("unknown, with no {}", self.over_what),
            None => format!("unknown for all {} {}", self.over, self.over_what),
        };
        let mut lines = vec![format!("{}: {figure}", self.name)];
        lines.extend(
            self.parts
                .iter()
                .map(|part| format!("  {} {}", part.count, part.what)),
        );
        lines.extend(self.repeated().iter().map(|repeated| {
            let goals: Vec<String> = repeated.goals.iter().map(|it| format!("#{it}")).collect();
            format!("  {}: goals {}", repeated.mistake, goals.join(", "))
        }));
        lines.extend(
            self.recent
                .iter()
                .map(|named| format!("    {} (unit {})", named.title, named.unit)),
        );
        lines.extend(
            self.unknown
                .iter()
                .map(|unknown| format!("  {} unknown: {}", unknown.count, unknown.why)),
        );
        lines.join("\n")
    }
}

impl Measures {
    pub fn human(&self) -> String {
        let period = self
            .since
            .map_or_else(String::new, |since| format!(" since {since}"));
        let mut blocks = vec![format!(
            "Gate passes{period}, and issues of {} landed{period}, by the issue list read at {}",
            self.repo, self.read_at
        )];
        blocks.extend(self.measures.iter().map(Measure::human));
        blocks.join("\n\n")
    }
}

struct Landed<'work> {
    goal: Result<u64, &'static str>,
    units: &'work [UnitWork],
    judged: Vec<(UnitId, Judged)>,
}

impl Landed<'_> {
    fn any_judged(&self, is: impl Fn(Judged) -> bool) -> bool {
        self.judged.iter().any(|(_, judged)| is(*judged))
    }

    fn last_corrected(&self) -> Result<Option<(i64, UnitId)>, &'static str> {
        self.goal?;
        let corrected = self
            .judged
            .iter()
            .filter_map(|(unit, judged)| Some((judged.corrected_by()?, *unit)))
            .max();
        if corrected.is_none() && self.any_judged(|judged| judged == Judged::NotSince) {
            return Err(NOT_SEEN);
        }
        Ok(corrected)
    }

    fn accepted_for(&self) -> Result<u64, &'static str> {
        let goal = self.goal?;
        if self.any_judged(|judged| judged == Judged::NotSince) {
            return Err(NOT_SEEN);
        }
        if self.any_judged(|judged| matches!(judged, Judged::Corrected { .. })) {
            return Err(NOT_SEEN_SINCE_CORRECTED);
        }
        Ok(goal)
    }
}

fn landed_issues<'work>(
    goals: &'work Goals,
    work: &'work Work,
    landed: &BTreeMap<UnitId, String>,
) -> Vec<Landed<'work>> {
    let landings = |units: &[UnitWork]| -> Vec<UnitId> {
        units
            .iter()
            .map(|work| work.unit)
            .filter(|unit| landed.contains_key(unit))
            .collect()
    };
    let mut issues = Vec::new();
    let mut listed = BTreeSet::new();
    for goal in &goals.goals {
        for issue in &goal.issues {
            listed.insert(issue.number);
            let units = landings(&issue.units);
            if units.is_empty() {
                continue;
            }
            issues.push(Landed {
                goal: if goal.elsewhere() {
                    Err(GOAL_ELSEWHERE)
                } else {
                    Ok(goal.number)
                },
                judged: units
                    .iter()
                    .map(|unit| {
                        (
                            *unit,
                            work.owner_views.judged_since_done(goal.number, *unit),
                        )
                    })
                    .collect(),
                units: &issue.units,
            });
        }
    }
    for (issue, units) in work.by_issue() {
        let known = issue.repo == goals.repo && listed.contains(&issue.number);
        if !known && !landings(units).is_empty() {
            issues.push(Landed {
                goal: Err(NOT_LISTED),
                units,
                judged: Vec::new(),
            });
        }
    }
    issues
}

fn verified_without_correction(issues: &[Landed<'_>]) -> Measure {
    let mut unknown = Unknowns::default();
    let (mut verified, mut judged) = (0, 0);
    for issue in issues {
        match issue.last_corrected() {
            Ok(corrected) => {
                judged += 1;
                verified += usize::from(corrected.is_none());
            }
            Err(why) => unknown.add(why),
        }
    }
    Measure::new(
        "Outcomes verified without correction",
        vec![Counted {
            count: verified,
            what: "seen by the operator with no correction since they landed",
        }],
        Relation::Of,
        (judged, "landed issues the operator has judged"),
        unknown,
    )
}

fn sent_back_by_a_reviewer(passes: Vec<GatePass>) -> Measure {
    let mut unknown = Unknowns::default();
    let mut judged = 0;
    let mut found = Vec::new();
    for pass in passes {
        match pass.sent_back {
            Ok(sent_back) => {
                judged += 1;
                if sent_back {
                    let (title, unit) = (pass.title, pass.unit);
                    found.push((pass.effect, Named { title, unit }));
                }
            }
            Err(why) => unknown.add(why),
        }
    }
    Measure::new(
        "Gate passes a reviewer found short of the goal",
        vec![Counted {
            count: found.len(),
            what: "sent back by the reviewer for a fix",
        }],
        Relation::Of,
        (judged, "gate passes a reviewer judged"),
        unknown,
    )
    .naming(found)
}

fn corrected_by_the_owner(issues: &[Landed<'_>], titles: &BTreeMap<UnitId, String>) -> Measure {
    let mut unknown = Unknowns::default();
    let mut judged = 0;
    let mut found = Vec::new();
    for issue in issues {
        match issue.last_corrected() {
            Ok(corrected) => {
                judged += 1;
                found.extend(corrected.map(|(at, unit)| {
                    let title = titles.get(&unit).cloned().unwrap_or_default();
                    (at, Named { title, unit })
                }));
            }
            Err(why) => unknown.add(why),
        }
    }
    Measure::new(
        "Landed issues the operator found short of the goal",
        vec![Counted {
            count: found.len(),
            what: "corrected by the operator since they landed",
        }],
        Relation::Of,
        (judged, "landed issues the operator has judged"),
        unknown,
    )
    .naming(found)
}

fn owner_merges(
    units: &[UnitWork],
    merged_by: &BTreeMap<UnitId, MergedBy>,
) -> Result<usize, &'static str> {
    let mut merges = 0;
    for work in units {
        match merged_by.get(&work.unit) {
            Some(MergedBy::NotRecorded) => return Err(MERGER_NOT_RECORDED),
            Some(MergedBy::Recorded(Merges::Project)) => merges += 1,
            Some(MergedBy::Recorded(Merges::Factory | Merges::StackLander))
            | Some(MergedBy::NoPullRequest)
            | None => {}
        }
    }
    Ok(merges)
}

fn corrections(views: &OwnerViews, goals: &BTreeSet<u64>, since: Option<Timestamp>) -> usize {
    let mut said = BTreeSet::new();
    for goal in goals {
        for correction in views.corrections(*goal) {
            if since.is_none_or(|since| correction.at >= since) {
                let recorded = &correction.recorded;
                said.insert((
                    recorded.extended_from.unwrap_or(*goal),
                    correction.at,
                    &recorded.remark.misunderstood,
                ));
            }
        }
    }
    said.len()
}

fn attention_per_accepted(
    issues: &[Landed<'_>],
    asked_by: &[UnitId],
    merged_by: &BTreeMap<UnitId, MergedBy>,
    views: &OwnerViews,
    since: Option<Timestamp>,
) -> Measure {
    let mut unknown = Unknowns::default();
    let mut goals = BTreeSet::new();
    let (mut accepted, mut questions, mut merges) = (0, 0, 0);
    for issue in issues {
        let known = issue
            .accepted_for()
            .and_then(|goal| Ok((goal, owner_merges(issue.units, merged_by)?)));
        match known {
            Ok((goal, merged)) => {
                accepted += 1;
                goals.insert(goal);
                merges += merged;
                questions += asked_by
                    .iter()
                    .filter(|unit| issue.units.iter().any(|work| work.unit == **unit))
                    .count();
            }
            Err(why) => unknown.add(why),
        }
    }
    Measure::new(
        "Human attention per accepted result",
        vec![
            Counted {
                count: questions,
                what: "questions their units asked",
            },
            Counted {
                count: merges,
                what: "pull requests merged by hand",
            },
            Counted {
                count: corrections(views, &goals, since),
                what: "corrections of their goals",
            },
        ],
        Relation::Over,
        (accepted, "accepted issues"),
        unknown,
    )
}

fn repeated_across_goals(views: &OwnerViews) -> Measure {
    let mut unknown = Unknowns::default();
    let (mut corrections, mut named) = (0, 0);
    for (_, correction) in views.all_corrections() {
        let OnGoal {
            remark,
            extended_from,
            ..
        } = &correction.recorded;
        if extended_from.is_some() {
            continue;
        }
        corrections += 1;
        if remark.mistake.is_some() {
            named += 1;
        } else {
            unknown.add(NOT_NAMED);
        }
    }
    let repeated: Vec<Repeated> = views
        .goals_by_mistake()
        .into_iter()
        .filter(|(_, goals)| goals.len() > 1)
        .map(|(mistake, goals)| Repeated {
            mistake: mistake.to_owned(),
            goals,
        })
        .collect();
    let judged = named > 0;
    Measure {
        name: "Mistakes repeated across goals",
        counted: judged.then_some(repeated.len()),
        relation: Relation::Over,
        over: corrections,
        over_what: "corrections ever recorded",
        parts: if judged {
            vec![Counted {
                count: repeated.len(),
                what: "mistake names recorded on two or more goals",
            }]
        } else {
            Vec::new()
        },
        unknown: unknown.listed(),
        recent: Vec::new(),
        repeated: Some(repeated),
    }
}

pub fn measures(
    state_dir: &Path,
    listing: &Listing,
    gate: &str,
    since: Option<Timestamp>,
) -> anyhow::Result<Measures> {
    let mut store = opened(state_dir)?;
    let work = Work::of(&mut store)?;
    let goals = Goals::of(listing, &work, &Places::of(state_dir, None)?);
    let asked_by: Vec<UnitId> = Tracker::new(&mut store)
        .questions()?
        .into_iter()
        .filter_map(|question| question.asked_by)
        .map(|asked| asked.unit)
        .collect();
    let sql = store.sql()?;
    let landed: BTreeMap<UnitId, String> =
        tracker::landed_since(sql, since.unwrap_or(Timestamp::MIN))?
            .into_iter()
            .map(|landed| (landed.unit, landed.title))
            .collect();
    let issues = landed_issues(&goals, &work, &landed);
    let merged_by = issues
        .iter()
        .flat_map(|issue| issue.units)
        .map(|work| Ok((work.unit, merged_by(sql, work.unit)?)))
        .collect::<Result<BTreeMap<UnitId, MergedBy>, store::Error>>()?;
    Ok(Measures {
        repo: listing.repo.clone(),
        read_at: listing.read_at,
        since,
        measures: vec![
            verified_without_correction(&issues),
            attention_per_accepted(&issues, &asked_by, &merged_by, &work.owner_views, since),
            sent_back_by_a_reviewer(gate_passes(sql, gate, since)?),
            corrected_by_the_owner(&issues, &landed),
            repeated_across_goals(&work.owner_views),
        ],
    })
}
