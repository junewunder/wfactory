use super::PACKAGE;
use super::targets::Asked;

pub fn asked_for(words: &[String]) -> Option<Vec<Asked>> {
    let left: Vec<&str> = words.iter().map(String::as_str).collect();
    let mut left = left.as_slice();
    let mut packages = Vec::new();
    while let [PACKAGE, package, rest @ ..] = left {
        packages.push(String::from(*package));
        left = rest;
    }
    let mut picked: Vec<Vec<String>> = Vec::new();
    loop {
        let (flags, rest) = match left {
            ["--lib", rest @ ..] => (&left[..1], rest),
            ["--test" | "--bin", _, rest @ ..] => (&left[..2], rest),
            _ => break,
        };
        picked.push(flags.iter().copied().map(String::from).collect());
        left = rest;
    }
    let word = match left {
        [] => None,
        [word] if !word.starts_with('-') => Some(String::from(*word)),
        _ => return None,
    };
    if packages.is_empty() || picked.is_empty() {
        return None;
    }
    Some(
        picked
            .into_iter()
            .map(|flags| Asked {
                packages: packages.clone(),
                flags,
                word: word.clone(),
            })
            .collect(),
    )
}
