use std::path::PathBuf;

use crate::hand::Hand;

pub type TellsOfLines = fn(&LinesNamed, &Hand<'_, ()>) -> anyhow::Result<()>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinesNamed {
    pub file: PathBuf,
    pub first: usize,
    pub last: usize,
}

impl LinesNamed {
    pub(crate) fn by(text: &str) -> Option<LinesNamed> {
        let (file, lines) = text.rsplit_once(':')?;
        let (first, last) = lines.split_once('-').unwrap_or((lines, lines));
        let (first, last) = (first.parse().ok()?, last.parse().ok()?);
        (!file.is_empty() && first > 0 && first <= last).then(|| LinesNamed {
            file: PathBuf::from(file),
            first,
            last,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::LinesNamed;

    #[test]
    fn lines_are_named_by_a_file_and_a_line_or_a_range() {
        let named = |file: &str, first, last| {
            Some(LinesNamed {
                file: PathBuf::from(file),
                first,
                last,
            })
        };
        assert_eq!(LinesNamed::by("a:b.rs:3-9"), named("a:b.rs", 3, 9));
        assert_eq!(LinesNamed::by("a.rs:3"), named("a.rs", 3, 3));
        for no_lines in [
            "a.rs", "a.rs:", "a.rs:0", "a.rs:9-3", "a.rs:x", ":3", "a.rs:3-",
        ] {
            assert_eq!(LinesNamed::by(no_lines), None, "{no_lines}");
        }
    }
}
