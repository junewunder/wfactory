use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Stops {
    Sometimes,
    OnlyItsFailure,
    Always,
}

impl Stops {
    pub fn always_if(is_always: bool) -> Stops {
        if is_always {
            Stops::Always
        } else {
            Stops::Sometimes
        }
    }
}

#[derive(Debug, Clone, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub name: String,
    pub stops: Stops,
    #[serde(skip)]
    pub at: usize,
}

impl PartialEq for Mark {
    fn eq(&self, other: &Mark) -> bool {
        (&self.name, self.stops) == (&other.name, other.stops)
    }
}

impl Mark {
    pub fn new(name: impl Into<String>, stops: Stops, at: usize) -> Mark {
        Mark {
            name: name.into(),
            stops,
            at,
        }
    }
}

pub fn added<'a>(was: &[Mark], now: &'a [Mark]) -> Option<&'a Mark> {
    if was.iter().any(|mark| mark.stops == Stops::Always) {
        return None;
    }
    let is_stopped_by_more = |stops: Stops| {
        let as_firm = |marks: &[Mark]| marks.iter().filter(|mark| mark.stops >= stops).count();
        as_firm(now) > as_firm(was)
    };
    let mut taken = was.to_vec();
    let mut found: Option<&Mark> = None;
    for mark in now {
        if let Some(at) = taken.iter().position(|taken| taken == mark) {
            taken.swap_remove(at);
        } else if is_stopped_by_more(mark.stops)
            && found.is_none_or(|found| mark.stops > found.stops)
        {
            found = Some(mark);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_is_added_when_a_test_that_ran_is_stopped_by_more_than_before() {
        use Stops::{Always, OnlyItsFailure, Sometimes};
        type Marks<'a> = &'a [(&'a str, Stops)];
        let cases: [(Marks<'_>, Marks<'_>, Option<&str>); 9] = [
            (&[], &[("a", Sometimes)], Some("a")),
            (&[("a", Sometimes)], &[("a", Sometimes)], None),
            (&[("a", Sometimes)], &[("b", Sometimes)], None),
            (
                &[("a", Sometimes)],
                &[("b", Always), ("a", Sometimes)],
                Some("b"),
            ),
            (&[("a", Sometimes)], &[("a", Always)], Some("a")),
            (
                &[("a", Sometimes)],
                &[("a", Sometimes), ("a", Sometimes)],
                Some("a"),
            ),
            (&[("a", OnlyItsFailure)], &[("b", Always)], Some("b")),
            (&[("a", OnlyItsFailure)], &[("b", Sometimes)], None),
            (&[("a", Always)], &[("b", Always), ("a", Always)], None),
        ];
        for (was, now, wanted) in cases {
            let marks = |marks: Marks<'_>| -> Vec<Mark> {
                marks
                    .iter()
                    .map(|(name, stops)| Mark::new(*name, *stops, 0))
                    .collect()
            };
            let (before, after) = (marks(was), marks(now));
            let added = added(&before, &after).map(|mark| mark.name.as_str());
            assert_eq!(added, wanted, "{was:?} {now:?}");
        }
    }
}
