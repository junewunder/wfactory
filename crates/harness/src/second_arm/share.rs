pub const LEAST: u8 = 10;
pub const MOST: u8 = 100 - LEAST;
pub const ENOUGH: usize = 10;
pub const LATEST: usize = 40;
const STEP: u8 = 10;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Record {
    pub finished: usize,
    pub clean: usize,
}

impl Record {
    fn rate(self) -> f64 {
        self.clean as f64 / self.finished as f64
    }

    fn is_enough(self) -> bool {
        self.finished >= ENOUGH
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Records {
    pub current: Record,
    pub second: Record,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Share {
    pub percent: u8,
    pub enough_to_tell: bool,
}

pub fn rule() -> String {
    format!(
        "Once each arm has {ENOUGH} finished units since the share was last set, the arm that more often lands without being sent back gets {STEP} points more than was set for every whole standard error between the two, counting the latest {LATEST} of each, and either arm always keeps at least {LEAST}% of the issues."
    )
}

pub fn now(set: u8, Records { current, second }: Records) -> Share {
    if !current.is_enough() || !second.is_enough() {
        return Share {
            percent: set,
            enough_to_tell: false,
        };
    }
    let points = STEP * whole_standard_errors_between(current, second);
    let percent = if second.rate() > current.rate() {
        set.saturating_add(points)
    } else {
        set.saturating_sub(points)
    };
    Share {
        percent: percent.clamp(LEAST, MOST),
        enough_to_tell: true,
    }
}

fn whole_standard_errors_between(one: Record, other: Record) -> u8 {
    let gap = (one.rate() - other.rate()).abs();
    let both = Record {
        finished: one.finished + other.finished,
        clean: one.clean + other.clean,
    }
    .rate();
    let error =
        (both * (1.0 - both) * (1.0 / one.finished as f64 + 1.0 / other.finished as f64)).sqrt();
    let most_that_matter = (MOST - LEAST) / STEP;
    (1..=most_that_matter)
        .take_while(|errors| gap > 0.0 && f64::from(*errors) * error <= gap)
        .last()
        .unwrap_or_default()
}

pub fn takes(percent: u8, place: i64) -> bool {
    let taken_before = |place: i64| (place * i64::from(percent)).div_euclid(100);
    taken_before(place + 1) > taken_before(place)
}
