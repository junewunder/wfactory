pub const TOP: &str = "";

pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or(TOP, |(parent, _)| parent)
}

pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub fn unversioned(program: &str) -> &str {
    match program.split_once('@') {
        Some((name, _)) if !name.is_empty() => name,
        _ => program,
    }
}

pub fn stem(path: &str) -> &str {
    let name = file_name(path);
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => name,
    }
}

pub fn shown(directory: &str) -> String {
    String::from(if directory == TOP { "." } else { directory })
}

pub fn inside(directory: &str, name: &str) -> String {
    if directory == TOP {
        name.to_owned()
    } else {
        format!("{directory}/{name}")
    }
}

pub fn joined(directory: &str, to: &str) -> Option<String> {
    if to.starts_with(['/', '~']) || to.contains('$') {
        return None;
    }
    let mut parts: Vec<&str> = directory
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    for part in to.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

pub fn upward(directory: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(directory), |at| (*at != TOP).then(|| parent(at)))
}

#[cfg(test)]
mod tests {
    use super::{joined, upward};

    #[test]
    fn a_path_is_followed_only_inside_the_repository() {
        let table = [
            ("", "a/b", Some("a/b")),
            ("a/b", "../c/", Some("a/c")),
            ("a", "./..", Some("")),
            ("a", "../..", None),
            ("a", "/tmp", None),
            ("a", "$HOME", None),
        ];
        for (from, to, reached) in table {
            assert_eq!(joined(from, to).as_deref(), reached, "{from} {to}");
        }
        assert_eq!(upward("a/b").collect::<Vec<_>>(), ["a/b", "a", ""]);
    }
}
