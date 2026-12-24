use crate::exchange::Exchanged;

pub const GENERATOR: u32 = 1;

const SHORT_TEXTS: [&str; 24] = [
    "",
    " ",
    "a",
    "h",
    "_",
    "\\",
    "Hello, World!",
    "snake_case",
    "UPPER lower",
    "part 3b",
    "Ångström Café",
    "Cafe\u{301}",
    "Straße",
    "ΟΔΟΣ",
    "Σ",
    "İstanbul",
    "हिन्दी",
    "العربية",
    "Ⓐ ² ½ Ⅷ",
    "٣٤",
    "日本語",
    "𝔘𝔫𝔦 😀 𐐀",
    "line\nline",
    "tab\tquote\"'",
];
const EDGES: [&str; 12] = [
    " ", "\n", "\r\n", "\t", "\u{0}", "\u{1f}", "\u{a0}", "\u{3000}", "+", "-", "0", ".",
];
const LETTERS: [(u32, u32); 8] = [
    (0x20, 0x7e),
    (0x20, 0x7e),
    (0x30, 0x39),
    (0x61, 0x7a),
    (0xa0, 0xff),
    (0x391, 0x3a1),
    (0x3b1, 0x3c9),
    (0x410, 0x44f),
];
const REALS: [f64; 12] = [
    0.0,
    -0.0,
    1.0,
    0.1,
    f64::NAN,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::MAX,
    f64::MIN,
    f64::MIN_POSITIVE,
    5e-324,
    f64::EPSILON,
];
const WHOLES: [i64; 6] = [i64::MIN, i64::MIN + 1, i64::MAX, i64::MAX - 1, 0, -1];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plain {
    Text,
    Whole { first: i64, last: i64 },
    Real,
    Truth,
}

const EVERY_WHOLE: Plain = Plain::Whole {
    first: i64::MIN,
    last: i64::MAX,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kind {
    pub plain: Plain,
    pub or_nothing: bool,
}

impl Kind {
    pub fn of_argument(name: &str, annotation: &str) -> Result<Kind, String> {
        Kind::annotated(annotation).ok_or_else(|| {
            format!("its argument {name} is {annotation}, and only str, int, float and bool, each perhaps with | None and an int perhaps with bounds, such as Annotated[int, Ge(1)], can be drawn")
        })
    }

    pub fn annotated(annotation: &str) -> Option<Kind> {
        let written = annotation.trim_matches(['\'', '"']);
        let inside = ["Optional[", "typing.Optional["]
            .iter()
            .find_map(|opens| written.strip_prefix(opens)?.strip_suffix(']'))
            .or_else(|| written.strip_suffix(" | None"))
            .or_else(|| written.strip_prefix("None | "));
        let written_plain = inside.unwrap_or(written);
        let plain = match written_plain {
            "str" => Plain::Text,
            "int" => EVERY_WHOLE,
            "float" => Plain::Real,
            "bool" => Plain::Truth,
            _ => bounded(written_plain)?,
        };
        Some(Kind {
            plain,
            or_nothing: inside.is_some(),
        })
    }
}

fn bounded(written: &str) -> Option<Plain> {
    let bounds = ["Annotated[int, ", "typing.Annotated[int, "]
        .iter()
        .find_map(|opens| written.strip_prefix(opens)?.strip_suffix(']'))?;
    let (mut first, mut last) = (i64::MIN, i64::MAX);
    for bound in bounds.split(", ") {
        let (name, limit) = bound.strip_suffix(')')?.split_once('(')?;
        let limit: i64 = limit.parse().ok()?;
        match name.rsplit('.').next()? {
            "Ge" => first = first.max(limit),
            "Gt" => first = first.max(limit.checked_add(1)?),
            "Le" => last = last.min(limit),
            "Lt" => last = last.min(limit.checked_sub(1)?),
            _ => return None,
        }
    }
    (first <= last).then_some(Plain::Whole { first, last })
}

fn moved_within(whole: i64, first: i64, last: i64) -> i128 {
    let (whole, first, last) = (i128::from(whole), i128::from(first), i128::from(last));
    first + (whole - first).abs() % (last - first + 1)
}

pub fn draw(kinds: &[Kind], seed: u64, count: usize) -> Vec<Vec<Exchanged>> {
    let mut chance = Chance(seed);
    (0..count)
        .map(|_| kinds.iter().map(|kind| chance.value(*kind)).collect())
        .collect()
}

struct Chance(u64);

impl Chance {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mixed = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, limit: u32) -> u32 {
        (self.next() % u64::from(limit)) as u32
    }

    fn between(&mut self, first: u32, last: u32) -> u32 {
        first + self.below(last - first + 1)
    }

    fn one_in(&mut self, limit: u32) -> bool {
        self.below(limit) == 0
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[(self.next() % from.len() as u64) as usize]
    }

    fn value(&mut self, kind: Kind) -> Exchanged {
        if kind.or_nothing && self.one_in(5) {
            return Exchanged::Nothing;
        }
        match kind.plain {
            Plain::Text => Exchanged::Text(self.text()),
            Plain::Whole { first, last } => {
                Exchanged::Whole(moved_within(self.whole(), first, last).to_string())
            }
            Plain::Real => Exchanged::Real(self.real()),
            Plain::Truth => Exchanged::Truth(self.one_in(2)),
        }
    }

    fn whole(&mut self) -> i64 {
        let size = match self.below(8) {
            0 | 1 => self.between(0, 3),
            2 | 3 => self.between(0, 12),
            4 => self.between(0, 100),
            5 => self.between(0, 100_000),
            6 => {
                let power = 1_i64 << self.below(63);
                return power - i64::from(self.below(3)) + 1;
            }
            _ => return self.pick(&WHOLES),
        };
        match self.one_in(4) {
            true => -i64::from(size),
            false => i64::from(size),
        }
    }

    fn real(&mut self) -> f64 {
        let size = match self.below(8) {
            0 => return self.pick(&REALS),
            1 => return f64::from_bits(self.next()),
            2 => f64::from(self.between(0, 20)),
            3 | 4 => f64::from(self.between(0, 10_000)) / 100.0,
            5 => f64::from(self.between(0, 80)) / 8.0,
            6 => f64::from(self.between(0, 1000) * 10 + 5) / 1000.0,
            _ => f64::from(self.next() as u32) / 1024.0,
        };
        match self.one_in(4) {
            true => -size,
            false => size,
        }
    }

    fn text(&mut self) -> String {
        match self.below(10) {
            0 | 1 => String::from(self.pick(&SHORT_TEXTS)),
            2 => self.letters(),
            3..=5 => self.written_quantity(),
            6 | 7 => {
                let (inside, edge) = (self.written_quantity(), self.pick(&EDGES));
                match self.one_in(3) {
                    true => format!("{inside}{edge}"),
                    false => format!("{edge}{inside}"),
                }
            }
            _ => {
                let pieces: Vec<String> = (0..self.between(2, 5)).map(|_| self.piece()).collect();
                pieces.join(self.pick(&["", " ", " ", "-", ", "]))
            }
        }
    }

    fn piece(&mut self) -> String {
        match self.below(3) {
            0 => self.letters(),
            1 => self.written_quantity(),
            _ => String::from(self.pick(&SHORT_TEXTS)),
        }
    }

    fn letters(&mut self) -> String {
        (0..self.between(1, 12))
            .filter_map(|_| {
                let (first, last) = self.pick(&LETTERS);
                char::from_u32(self.between(first, last))
            })
            .collect()
    }

    fn written_quantity(&mut self) -> String {
        match self.below(6) {
            0 => self.digits(),
            1 => format!("{}.{:02}", self.digits(), self.below(100)),
            2 => format!(
                "{:04}-{:02}-{:02}",
                self.between(1900, 2100),
                self.between(1, 12),
                self.between(1, 31)
            ),
            _ => self.duration(),
        }
    }

    fn duration(&mut self) -> String {
        let mut units: Vec<char> = "hms".chars().filter(|_| !self.one_in(3)).collect();
        if self.one_in(6) {
            units.reverse();
        }
        units
            .iter()
            .map(|unit| format!("{}{unit}", self.digits()))
            .collect()
    }

    fn digits(&mut self) -> String {
        match self.below(8) {
            0 => format!("{:010}", self.next() % 10_000_000_000),
            1 => format!("{:02}", self.below(60)),
            _ => self.below(100).to_string(),
        }
    }
}
