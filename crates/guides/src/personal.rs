use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use wf::first_look::WorkTree;
use wf::hook::Step;

use crate::checkout::read;
use crate::guide::{Guide, Keeper, Read};

const FOLDER: &str = "wf/guides";
const EXTENSION: &str = "md";
const REMOTE: &str = "origin";
const ON_THIS_MACHINE: &str = "local";
const PORTS_SAY_NOTHING_OF_THE_REPOSITORY: [&str; 2] = ["ssh", "git+ssh"];

pub fn for_every_repo() -> PathBuf {
    jobs::config_dir().join(FOLDER)
}

pub fn for_this_repo(tree: &WorkTree) -> anyhow::Result<Option<PathBuf>> {
    let answer = tree.git(&["ls-remote", "--get-url", REMOTE], None, None)?;
    let address = String::from_utf8_lossy(&answer);
    Ok(named_after(address.trim(), tree.folder()).map(|name| for_every_repo().join(name)))
}

pub fn kept_for(tree: &WorkTree) -> anyhow::Result<Read> {
    let every_repo = for_every_repo();
    let mut kept = Read::default();
    let mut add = |keeper, files: Vec<PathBuf>| {
        for file in files {
            let Read { guides, faults } = read(tree.folder(), &file, keeper, |_| Ok(()));
            kept.guides.extend(guides);
            let in_its_file = |fault| format!("{}: {fault}", file.display());
            kept.faults.extend(faults.into_iter().map(in_its_file));
        }
    };
    if let Some(folder) = wf::private_guides(tree.folder()) {
        let files = guides_files_in(&folder).unwrap_or_default();
        add(Keeper::PersonForThisRepo, files);
    }
    let Some(files) = guides_files_in(&every_repo) else {
        return Ok(kept);
    };
    add(Keeper::PersonForEveryRepo, files);
    if holds_a_folder(&every_repo)
        && let Some(files) = for_this_repo(tree)?.and_then(|folder| guides_files_in(&folder))
    {
        add(Keeper::PersonForThisRepo, files);
    }
    Ok(kept)
}

pub fn private_ones_named_as_the_repos(
    tree: &WorkTree,
    kept: &[Guide],
    of_the_repo: &[Guide],
) -> Vec<String> {
    let Some(folder) = wf::private_guides(tree.folder()) else {
        return Vec::new();
    };
    let is_private = |guide: &&Guide| guide.file().starts_with(&folder);
    let twice = kept.iter().filter(is_private).filter_map(|private| {
        let other = of_the_repo.iter().find(|it| it.name == private.name)?;
        Some(format!(
            "{}: {} has the same name: rename one",
            private.file().display(),
            tree.folder().join(other.file()).display()
        ))
    });
    twice.collect()
}

fn guides_files_in(folder: &Path) -> Option<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = folder
        .read_dir()
        .ok()?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|found| found == EXTENSION) && path.is_file())
        .collect();
    files.sort_unstable();
    Some(files)
}

fn holds_a_folder(folder: &Path) -> bool {
    folder
        .read_dir()
        .is_ok_and(|entries| entries.flatten().any(|entry| entry.path().is_dir()))
}

pub fn the_harness_started_it(step: Option<Step>) -> bool {
    let is_set = |name| std::env::var_os(name).is_some();
    step.is_some() || is_set(lane::WF_UNIT) || is_set(lane::WF_STARTED_OUTSIDE_A_UNIT)
}

pub struct ForSession {
    a_person_opened_it: bool,
    by_tree: RefCell<BTreeMap<String, Vec<Guide>>>,
}

impl ForSession {
    pub fn at(step: Option<Step>) -> ForSession {
        ForSession {
            a_person_opened_it: !the_harness_started_it(step),
            by_tree: RefCell::default(),
        }
    }

    pub fn beside(&self, tree: &WorkTree) -> Vec<Guide> {
        if !self.a_person_opened_it {
            return Vec::new();
        }
        self.by_tree
            .borrow_mut()
            .entry(tree.top.clone())
            .or_insert_with(|| kept_for(tree).unwrap_or_default().guides)
            .clone()
    }
}

fn named_after(address: &str, checkout: &Path) -> Option<PathBuf> {
    let (host, path) = match address.split_once("://") {
        Some(("file", path)) => return named_after_a_folder(Path::new(path)),
        Some((scheme, rest)) => {
            let (authority, path) = rest.split_once('/')?;
            let says_nothing = PORTS_SAY_NOTHING_OF_THE_REPOSITORY.contains(&scheme);
            let host = without_the_user(authority);
            let host = if says_nothing {
                without_the_port(host)
            } else {
                host
            };
            (host, path)
        }
        None if address == REMOTE => return None,
        None => match address.split_once(':') {
            Some((authority, path)) if !authority.contains('/') => {
                (without_the_user(authority), path)
            }
            _ => return named_after_a_folder(&checkout.join(address)),
        },
    };
    let path = without_the_ending(path).to_lowercase();
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let host = host.to_lowercase();
    let mut named = [host.as_str()].into_iter().chain(parts.iter().copied());
    let stays_below = named.all(|part| !part.is_empty() && part != "." && part != "..");
    (stays_below && !parts.is_empty()).then(|| Path::new(&host).join(parts.join("/")))
}

fn named_after_a_folder(folder: &Path) -> Option<PathBuf> {
    let real = folder.canonicalize().ok()?;
    let real = Path::new(without_the_ending(real.to_str()?));
    let below = real
        .components()
        .filter(|part| matches!(part, Component::Normal(_)));
    Some(Path::new(ON_THIS_MACHINE).join(below.collect::<PathBuf>()))
}

fn without_the_user(authority: &str) -> &str {
    authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
}

fn without_the_port(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => name,
        _ => host,
    }
}

fn without_the_ending(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    path.strip_suffix(".git")
        .unwrap_or(path)
        .trim_end_matches('/')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(address: &str) -> Option<String> {
        named_after(address, Path::new("/"))
            .map(|name| name.into_os_string().into_string().unwrap())
    }

    #[test]
    fn every_way_to_write_a_remote_names_one_folder() {
        for address in [
            "https://example.com/ada/toy",
            "https://example.com/ada/toy.git",
            "https://ada:secret@example.com/ada/toy.git/",
            "http://Example.com/Ada/Toy",
            "ssh://git@example.com/ada/toy.git",
            "ssh://git@example.com:2222/ada/toy.git",
            "git@example.com:ada/toy.git",
            "example.com:/ada/toy",
        ] {
            assert_eq!(
                named(address).as_deref(),
                Some("example.com/ada/toy"),
                "{address}"
            );
        }
    }

    #[test]
    fn another_host_port_owner_or_name_is_another_folder_and_none_leaves_the_persons_own() {
        for (address, name) in [
            ("https://example.org/ada/toy", "example.org/ada/toy"),
            (
                "https://example.com:8443/ada/toy",
                "example.com:8443/ada/toy",
            ),
            (
                "https://example.com/group/ada/toy",
                "example.com/group/ada/toy",
            ),
            (
                "git@example.com:ada/toy.github.io",
                "example.com/ada/toy.github.io",
            ),
        ] {
            assert_eq!(named(address).as_deref(), Some(name), "{address}");
        }
        for address in [
            "origin",
            "https://example.com",
            "https://example.com/",
            "https://example.com/../../x",
            "git@example.com:../x",
            "https://../x",
            "/no/such/folder",
        ] {
            assert_eq!(named(address), None, "{address}");
        }
    }

    #[test]
    fn a_remote_on_this_machine_is_named_by_where_it_is_however_it_is_written() {
        let world = tempfile::tempdir().unwrap();
        let top = world.path().canonicalize().unwrap();
        let remote = top.join("toy.git");
        for folder in ["toy.git", "checkout"] {
            std::fs::create_dir(top.join(folder)).unwrap();
        }
        let expected = Path::new(ON_THIS_MACHINE).join(top.join("toy").strip_prefix("/").unwrap());
        for address in [
            remote.display().to_string(),
            format!("file://{}", remote.display()),
            String::from("../toy.git"),
        ] {
            let name = named_after(&address, &top.join("checkout"));
            assert_eq!(name, Some(expected.clone()), "{address}");
        }
    }
}
