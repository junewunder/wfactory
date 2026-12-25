pub const TOP: &str = "";

pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or(TOP, |(parent, _)| parent)
}

pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub fn inside(folder: &str, name: &str) -> String {
    if folder == TOP {
        name.to_owned()
    } else {
        format!("{folder}/{name}")
    }
}

pub fn below<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    if folder == TOP {
        Some(path)
    } else {
        path.strip_prefix(folder)?.strip_prefix('/')
    }
}

pub fn above(folder: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(folder), |at| (*at != TOP).then(|| parent(at))).skip(1)
}

pub fn joined(folder: &str, to: &str) -> Option<String> {
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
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
