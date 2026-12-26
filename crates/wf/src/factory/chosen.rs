use std::ops::Deref;

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChosenBy {
    Factory,
    Wf,
}

#[derive(Debug)]
pub struct Chosen<T> {
    value: T,
    by: ChosenBy,
}

impl<T> Chosen<T> {
    pub fn by_wf(value: T) -> Chosen<T> {
        Chosen {
            value,
            by: ChosenBy::Wf,
        }
    }

    pub fn by_factory(value: T) -> Chosen<T> {
        Chosen {
            value,
            by: ChosenBy::Factory,
        }
    }

    pub(super) fn changed(self, change: impl FnOnce(T) -> T) -> Chosen<T> {
        Chosen {
            value: change(self.value),
            by: self.by,
        }
    }

    pub fn by(&self) -> ChosenBy {
        self.by
    }
}

impl<T> Deref for Chosen<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T: std::fmt::Display> std::fmt::Display for Chosen<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.value.fmt(f)
    }
}
