use std::collections::HashMap;

type Counted<'a> = HashMap<&'a [u8], usize>;

fn is_telling(line: &[u8]) -> bool {
    line.iter()
        .any(|byte| byte.is_ascii_alphanumeric() || !byte.is_ascii())
}

fn telling_lines(content: &[u8]) -> Counted<'_> {
    let mut counted = HashMap::new();
    for line in content.split(|byte| *byte == b'\n') {
        if is_telling(line) {
            *counted.entry(line).or_default() += 1;
        }
    }
    counted
}

fn times(counted: &Counted<'_>, line: &[u8]) -> usize {
    counted.get(line).copied().unwrap_or_default()
}

fn more_in<'a>(one: &Counted<'a>, other: &Counted<'_>) -> Vec<&'a [u8]> {
    one.iter()
        .filter(|(line, count)| **count > times(other, line))
        .map(|(line, _)| *line)
        .collect()
}

pub fn is_still_in(now: &[u8], changed: &[u8], before: &[u8]) -> bool {
    let [now, changed, before] = [now, changed, before].map(telling_lines);
    let added = more_in(&changed, &before);
    let removed = more_in(&before, &changed);
    if added.is_empty() && removed.is_empty() {
        return true;
    }
    if added.is_empty() {
        return removed
            .iter()
            .any(|line| times(&now, line) < times(&before, line));
    }
    added
        .iter()
        .any(|line| times(&now, line) > times(&before, line))
}

#[cfg(test)]
mod tests {
    use super::is_still_in;

    #[test]
    fn a_change_is_in_a_file_while_a_line_it_added_or_only_took_out_still_is_so() {
        let before = b"a\nb\n}\n";
        for (now, changed, is_in_it) in [
            ("a\nb\n}\nmine\nlater\n", "a\nb\n}\nmine\n", true),
            ("a\nb\n}\nlater\n", "a\nb\n}\nmine\n", false),
            ("a\nb\n}\nlater\n}\n", "a\nb\n}\nmine\n}\n", false),
            ("a\nb\n}\nb\n", "a\nb\n}\nb\n", true),
            ("a\n}\nlater\n", "a\n}\n", true),
            ("a\nb\n}\nlater\n", "a\n}\n", false),
            ("a\nc\n}\n", "a\nmine\n}\n", false),
        ] {
            assert_eq!(
                is_still_in(now.as_bytes(), changed.as_bytes(), before),
                is_in_it,
                "{changed:?} in {now:?}"
            );
        }
    }
}
