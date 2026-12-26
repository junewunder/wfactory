#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Word(String),
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    numbers: Vec<u64>,
    is_released: bool,
    before_the_release: Vec<Part>,
}

fn parse(text: &str) -> Option<Version> {
    let text = text.split('+').next()?;
    let (numbers, before) = match text.split_once('-') {
        Some((numbers, before)) => (numbers, Some(before)),
        None => (text, None),
    };
    let part = |part: &str| {
        part.parse()
            .map_or_else(|_| Part::Word(part.to_owned()), Part::Number)
    };
    Some(Version {
        numbers: numbers
            .split('.')
            .map(|number| number.parse().ok())
            .collect::<Option<_>>()?,
        is_released: before.is_none(),
        before_the_release: before
            .map(|before| before.split('.').map(part).collect())
            .unwrap_or_default(),
    })
}

pub fn is_newer(one: &str, other: &str) -> bool {
    parse(one)
        .zip(parse(other))
        .is_some_and(|(one, other)| one > other)
}

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn versions_are_ordered_by_number_and_a_candidate_comes_before_its_release() {
        let in_order = [
            "0.9.0",
            "0.10.0-rc.2",
            "0.10.0-rc.10",
            "0.10.0-rc.x",
            "0.10.0",
            "0.10.1",
            "1.0.0",
        ];
        for (at, older) in in_order.iter().enumerate() {
            for newer in &in_order[at + 1..] {
                assert!(is_newer(newer, older), "{newer} {older}");
                assert!(!is_newer(older, newer), "{older} {newer}");
            }
            assert!(!is_newer(older, older));
        }
        assert!(!is_newer("nightly", "0.1.0"));
        assert!(!is_newer("1.0.0+two", "1.0.0+one"));
    }
}
