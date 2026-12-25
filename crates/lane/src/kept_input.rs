use serde_json::Value;

use crate::review::{ReviewAsk, ReviewStep};
use crate::session::{Ask, Selected};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Offer,
    Words,
    Setting,
    Work,
}

impl Part {
    fn may_be_added(self) -> bool {
        match self {
            Part::Offer | Part::Words | Part::Setting => true,
            Part::Work => false,
        }
    }

    fn may_be_changed(self) -> bool {
        match self {
            Part::Offer | Part::Words => true,
            Part::Setting | Part::Work => false,
        }
    }
}

type Parts = &'static [(&'static str, Part)];

macro_rules! parts_of {
    ($asked:ident $(<$of:ident>)? { $($field:ident: $part:ident),* $(,)? }) => {{
        let _every_field_is_named = |$asked { $($field: _),* }: $asked $(<$of>)?| ();
        &[$((stringify!($field), Part::$part)),*]
    }};
}

pub(crate) trait Kept {
    fn parts() -> Vec<Parts>;

    fn part(name: &str) -> Part {
        Self::parts()
            .into_iter()
            .flatten()
            .find(|(named, _)| *named == name)
            .map_or(Part::Work, |(_, part)| *part)
    }
}

impl Kept for Ask {
    fn parts() -> Vec<Parts> {
        vec![parts_of!(Ask {
            prompt: Words,
            read_first: Words,
            may_run: Offer,
            may_start: Offer,
            may_prove: Offer,
            asks_once_for: Offer,
            time_limit: Setting,
            memory_max: Setting,
            memory_needed: Setting,
            slots: Setting,
            silent_after: Setting,
            worker: Work,
            continues: Work,
        })]
    }
}

impl Kept for ReviewStep {
    fn parts() -> Vec<Parts> {
        vec![
            parts_of!(ReviewAsk {
                prompt: Work,
                read_first: Work,
                time_limit: Setting,
                asks_what_else: Setting,
                another_approach: Setting,
                worker: Work,
            }),
            parts_of!(ReviewStep {
                ask: Work,
                commit: Work,
                continues: Work,
            }),
        ]
    }
}

impl<T: Kept> Kept for Selected<T> {
    fn parts() -> Vec<Parts> {
        let mut parts = T::parts();
        parts.push(parts_of!(Selected<T> {
            input: Work,
            provider: Work,
        }));
        parts
    }
}

pub(crate) struct Difference<'v> {
    began_with: &'v Value,
    asked: &'v Value,
}

impl<'v> Difference<'v> {
    pub(crate) fn between(began_with: &'v Value, asked: &'v Value) -> Difference<'v> {
        Difference { began_with, asked }
    }

    pub(crate) fn leaves_the_work_as_it_was<T: Kept>(&self) -> bool {
        self.began_with.is_object()
            && self.added().iter().all(|name| T::part(name).may_be_added())
            && self
                .changed()
                .iter()
                .all(|name| T::part(name).may_be_changed())
    }

    pub(crate) fn added(&self) -> Vec<&'v str> {
        names(self.asked)
            .filter(|name| self.began_with.get(name).is_none())
            .collect()
    }

    pub(crate) fn changed(&self) -> Vec<&'v str> {
        names(self.began_with)
            .filter(|name| self.began_with.get(name) != self.asked.get(name))
            .collect()
    }
}

fn names(input: &Value) -> impl Iterator<Item = &str> {
    input
        .as_object()
        .into_iter()
        .flat_map(|fields| fields.keys())
        .map(String::as_str)
}

pub(crate) fn listed(mut names: Vec<&str>) -> Option<String> {
    names.sort_unstable();
    (!names.is_empty()).then(|| names.join(", "))
}
