pub const TOP: &str = "";
const FROM_THE_TOP: &str = "%top%";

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

pub fn from_the_top(directory: &str) -> String {
    inside(FROM_THE_TOP, directory)
        .trim_end_matches('/')
        .to_owned()
}

pub fn is_from_the_top(path: &str) -> bool {
    path.starts_with(FROM_THE_TOP)
}

pub fn as_typed_in(directory: &str, path: &str) -> Option<String> {
    if !is_from_the_top(path) {
        return None;
    }
    let to = joined(directory, path)?;
    let to: Vec<&str> = to.split('/').filter(|part| !part.is_empty()).collect();
    let from: Vec<&str> = directory
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let shared = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts = vec![".."; from.len() - shared];
    if parts.is_empty() {
        parts.push(".");
    }
    parts.extend(&to[shared..]);
    Some(parts.join("/"))
}

pub fn typed_throughout(directory: &str, word: &str) -> String {
    let top = as_typed_in(directory, FROM_THE_TOP).unwrap_or_default();
    word.replace(FROM_THE_TOP, &top)
}

pub fn joined(directory: &str, to: &str) -> Option<String> {
    if let Some(below) = to.strip_prefix(FROM_THE_TOP) {
        return joined(TOP, below.trim_start_matches('/'));
    }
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
    use super::{as_typed_in, from_the_top, joined, upward};

    #[test]
    fn a_path_from_the_top_is_the_same_file_in_every_folder() {
        let table = [
            ("", "", "/tools/a", "tools/a", "./tools/a"),
            ("web", "", "/tools/a", "tools/a", "../tools/a"),
            ("web/app", "web", "/a", "web/a", "../a"),
            ("web", "web", "", "web", "."),
            ("", "web", "/../a", "a", "./a"),
        ];
        for (from, folder, below, reached, typed) in table {
            let path = format!("{}{below}", from_the_top(folder));
            assert_eq!(joined(from, &path).as_deref(), Some(reached), "{path}");
            assert_eq!(as_typed_in(from, &path).as_deref(), Some(typed), "{path}");
        }
        assert_eq!(as_typed_in("web", "/bin/echo"), None);
    }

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
