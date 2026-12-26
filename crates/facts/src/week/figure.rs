use serde::Serialize;

use crate::facts::Facts;

const FEWEST_SESSIONS_TO_JUDGE: usize = 5;
const FEWEST_WEEKS_TO_COMPARE: usize = 3;
const SMALLEST_CHANGE: f64 = 3.0;
const SHOWN_WITH_A_DECIMAL_BELOW: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    TooFewSessions,
    TooFewEarlierWeeks,
    Compared,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Counted {
    pub count: usize,
    pub of: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct Group {
    said_before_each_line: &'static str,
    pub this: Vec<Facts>,
    pub before: Vec<Vec<Facts>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Figure {
    name: String,
    this: Counted,
    weeks_before: Vec<Counted>,
    change: Option<Change>,
    #[serde(skip)]
    to_do_if_up: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Change {
    Up,
    Down,
}

impl Counted {
    pub fn all(count: usize) -> Counted {
        Counted { count, of: None }
    }

    pub fn part(count: usize, of: usize) -> Counted {
        Counted {
            count,
            of: Some(of),
        }
    }

    pub fn known<'f, T>(
        sessions: &'f [Facts],
        fact: impl Fn(&'f Facts) -> Option<T>,
        counts: impl Fn(&T) -> bool,
    ) -> Counted {
        let known: Vec<T> = sessions.iter().filter_map(fact).collect();
        Counted::part(
            known.iter().filter(|fact| counts(fact)).count(),
            known.len(),
        )
    }

    fn value(self) -> Option<f64> {
        match self.of {
            None => Some(self.count as f64),
            Some(0) => None,
            Some(of) => Some(self.count as f64 / of as f64),
        }
    }

    fn shown(self, value: f64) -> String {
        if self.of.is_none() {
            return format!("{value}");
        }
        let percent = value * 100.0;
        if percent > 0.0 && percent < SHOWN_WITH_A_DECIMAL_BELOW {
            format!("{percent:.1}%")
        } else {
            format!("{percent:.0}%")
        }
    }
}

impl std::fmt::Display for Counted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.of {
            None => write!(f, "{}", self.count),
            Some(of) => write!(f, "{} of {of}", self.count),
        }
    }
}

struct Before {
    weeks: usize,
    mean: f64,
    least: f64,
    most: f64,
}

impl Before {
    fn of(weeks: &[Counted]) -> Option<Before> {
        let values: Vec<f64> = weeks.iter().filter_map(|week| week.value()).collect();
        (values.len() >= FEWEST_WEEKS_TO_COMPARE).then(|| Before {
            weeks: values.len(),
            mean: values.iter().sum::<f64>() / values.len() as f64,
            least: values.iter().copied().fold(f64::INFINITY, f64::min),
            most: values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        })
    }

    fn change_to(&self, this: Counted) -> Option<Change> {
        let apart = this.value()? - self.mean;
        let in_things = apart * this.of.map_or(1.0, |of| of as f64);
        let is_a_change =
            apart.abs() > self.most - self.least && in_things.abs() >= SMALLEST_CHANGE;
        is_a_change.then_some(if apart > 0.0 {
            Change::Up
        } else {
            Change::Down
        })
    }
}

impl Group {
    pub(super) fn of(said_before_each_line: &'static str, weeks: Vec<Vec<Facts>>) -> Group {
        let mut weeks = weeks.into_iter();
        let this = weeks.next().unwrap_or_default();
        let mut before: Vec<Vec<Facts>> = weeks.collect();
        while before.last().is_some_and(Vec::is_empty) {
            before.pop();
        }
        Group {
            said_before_each_line,
            this,
            before,
        }
    }

    pub fn standing(&self) -> Standing {
        if self.this.len() < FEWEST_SESSIONS_TO_JUDGE {
            Standing::TooFewSessions
        } else if self.before.len() < FEWEST_WEEKS_TO_COMPARE {
            Standing::TooFewEarlierWeeks
        } else {
            Standing::Compared
        }
    }

    pub fn figure(&self, name: &str, count: impl Fn(&[Facts]) -> Counted) -> Figure {
        let this = count(&self.this);
        let weeks_before: Vec<Counted> = self.before.iter().map(|week| count(week)).collect();
        let change = match self.standing() {
            Standing::Compared => {
                Before::of(&weeks_before).and_then(|before| before.change_to(this))
            }
            Standing::TooFewSessions | Standing::TooFewEarlierWeeks => None,
        };
        Figure {
            name: format!("{}{name}", self.said_before_each_line),
            this,
            weeks_before,
            change,
            to_do_if_up: None,
        }
    }
}

impl Figure {
    #[must_use]
    pub fn to_do_if_up(self, to_do: &'static str) -> Figure {
        Figure {
            to_do_if_up: Some(to_do),
            ..self
        }
    }

    pub fn changed(&self) -> bool {
        self.change.is_some()
    }

    pub(super) fn to_do(&self) -> Option<String> {
        self.to_do_if_up
            .filter(|_| self.change == Some(Change::Up))
            .map(str::to_owned)
    }

    pub fn in_words(&self) -> String {
        let shown = |value: f64| self.this.shown(value);
        let this = match (self.this.of, self.this.value()) {
            (Some(_), Some(share)) => format!("{} ({})", shown(share), self.this),
            _ => self.this.to_string(),
        };
        let mut words = format!("{}: {this}", self.name);
        if let Some(change) = self.change {
            words.push_str(match change {
                Change::Up => ", up",
                Change::Down => ", down",
            });
        }
        let last = self.weeks_before.first().and_then(|week| week.value());
        if let Some(last) = last {
            words.push_str(&format!(" from {} the week before", shown(last)));
        }
        if let Some(before) = Before::of(&self.weeks_before) {
            let all = self.weeks_before.len();
            let compared = if before.weeks == all {
                format!("the {all}")
            } else {
                format!("{} of the {all}", before.weeks)
            };
            words.push_str(&format!(
                "; {} to {} in {compared} weeks before",
                shown(before.least),
                shown(before.most),
            ));
        }
        words
    }
}

#[cfg(test)]
mod tests {
    use super::{Before, Change, Counted};

    fn counts(weeks: [usize; 4], this: usize) -> Option<Change> {
        Before::of(&weeks.map(Counted::all))
            .unwrap()
            .change_to(Counted::all(this))
    }

    fn shares(weeks: [(usize, usize); 4], this: (usize, usize)) -> Option<Change> {
        Before::of(&weeks.map(|(count, of)| Counted::part(count, of)))
            .unwrap()
            .change_to(Counted::part(this.0, this.1))
    }

    #[test]
    fn a_change_is_larger_than_the_weeks_before_differ_among_themselves() {
        assert_eq!(counts([20, 24, 18, 22], 28), Some(Change::Up));
        assert_eq!(counts([20, 24, 18, 22], 14), Some(Change::Down));
        assert_eq!(counts([20, 24, 18, 22], 26), None);
        assert_eq!(counts([5, 40, 10, 30], 50), None);
    }

    #[test]
    fn one_or_two_more_than_in_weeks_that_were_all_alike_is_no_change() {
        assert_eq!(counts([10; 4], 12), None);
        assert_eq!(counts([10; 4], 13), Some(Change::Up));
        assert_eq!(shares([(1, 10); 4], (3, 10)), None);
        assert_eq!(shares([(1, 10); 4], (4, 10)), Some(Change::Up));
    }

    #[test]
    fn twice_the_sessions_with_the_same_share_is_no_change_of_the_share() {
        assert_eq!(shares([(5, 10); 4], (10, 20)), None);
        assert_eq!(shares([(5, 10); 4], (0, 0)), None);
    }

    #[test]
    fn weeks_with_nothing_to_take_a_share_of_are_not_compared_with() {
        let weeks = [(1, 10), (0, 0), (1, 10), (0, 0)].map(|(n, of)| Counted::part(n, of));
        assert!(Before::of(&weeks).is_none());
    }
}
