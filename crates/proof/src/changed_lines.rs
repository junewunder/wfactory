use std::collections::HashMap;

const MOST_PAIRS_COMPARED: usize = 4_000_000;

#[derive(Debug, PartialEq, Eq)]
pub struct ChangedLines {
    pub removed: Vec<usize>,
    pub added: Vec<usize>,
}

impl ChangedLines {
    pub fn between(old: &[&str], new: &[&str]) -> ChangedLines {
        let alike = |pair: &(&&str, &&str)| pair.0 == pair.1;
        let after = old
            .iter()
            .rev()
            .zip(new.iter().rev())
            .take_while(alike)
            .count();
        let (old, new) = (&old[..old.len() - after], &new[..new.len() - after]);
        let before = old.iter().zip(new).take_while(alike).count();
        let (old, new) = (&old[before..], &new[before..]);
        let mut changed = if old.len().saturating_mul(new.len()) > MOST_PAIRS_COMPARED {
            whatever_their_order(old, new)
        } else {
            in_their_order(old, new)
        };
        for at in changed.removed.iter_mut().chain(&mut changed.added) {
            *at += before;
        }
        changed
    }
}

fn in_their_order(old: &[&str], new: &[&str]) -> ChangedLines {
    let width = new.len() + 1;
    let mut kept = vec![0u32; (old.len() + 1) * width];
    for (row, was) in old.iter().enumerate() {
        for (column, is) in new.iter().enumerate() {
            let here = row * width + column;
            kept[here + width + 1] = if was == is {
                kept[here] + 1
            } else {
                kept[here + 1].max(kept[here + width])
            };
        }
    }
    let mut changed = ChangedLines {
        removed: Vec::new(),
        added: Vec::new(),
    };
    let (mut row, mut column) = (old.len(), new.len());
    while row > 0 || column > 0 {
        let here = row * width + column;
        if row > 0 && column > 0 && old[row - 1] == new[column - 1] {
            row -= 1;
            column -= 1;
        } else if row == 0 || column > 0 && kept[here - 1] >= kept[here - width] {
            column -= 1;
            changed.added.push(column);
        } else {
            row -= 1;
            changed.removed.push(row);
        }
    }
    changed.removed.reverse();
    changed.added.reverse();
    changed
}

fn whatever_their_order(old: &[&str], new: &[&str]) -> ChangedLines {
    let not_in = |lines: &[&str], others: &[&str]| {
        let mut left: HashMap<&str, usize> = HashMap::new();
        for other in others {
            *left.entry(other).or_default() += 1;
        }
        let mut alone = Vec::new();
        for (at, line) in lines.iter().enumerate() {
            match left.get_mut(line) {
                Some(left) if *left > 0 => *left -= 1,
                _ => alone.push(at),
            }
        }
        alone
    };
    ChangedLines {
        removed: not_in(old, new),
        added: not_in(new, old),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_lines_that_differ_are_changed() {
        for (old, new, removed, added) in [
            ("a b c", "a b c", vec![], vec![]),
            ("", "a b", vec![], vec![0, 1]),
            ("a b", "", vec![0, 1], vec![]),
            ("a b c d", "a x c y d", vec![1], vec![1, 3]),
            ("m a", "m n m a", vec![], vec![0, 1]),
            ("m a", "m a m b", vec![], vec![2, 3]),
            ("m a b e", "m x a m e z", vec![2], vec![1, 3, 5]),
        ] {
            let lines = |text: &'static str| text.split_whitespace().collect::<Vec<_>>();
            assert_eq!(
                ChangedLines::between(&lines(old), &lines(new)),
                ChangedLines { removed, added },
                "{old} -> {new}"
            );
        }
    }

    #[test]
    fn in_a_file_too_long_to_compare_in_order_an_added_line_is_still_found() {
        let old: Vec<String> = (0..3000).map(|line| format!("a{line}")).collect();
        let mut new: Vec<String> = old.iter().rev().cloned().collect();
        new.insert(1500, String::from("b"));
        let old: Vec<&str> = old.iter().map(String::as_str).collect();
        let new: Vec<&str> = new.iter().map(String::as_str).collect();
        let changed = ChangedLines::between(&old, &new);
        assert_eq!((changed.removed, changed.added), (vec![], vec![1500]));
    }
}
