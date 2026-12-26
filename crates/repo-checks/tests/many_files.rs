#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use repo_checks::list;

const TEXT: &str = r#"{"scripts": {"lint": "eslint ."}}"#;
const FILES: usize = 40_000;
const PACKAGES: usize = 500;
const OWN_PACKAGES: usize = 60;
const OTHERS_OPENED_AT_MOST: usize = 100;

fn git(folder: &Path, args: &[&str], asked: &str) -> String {
    let mut child = Command::new("git")
        .args(args)
        .current_dir(folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(asked.as_bytes()).unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn names() -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for package in 0..PACKAGES {
        let folder = match package.checked_sub(OWN_PACKAGES) {
            None => format!("packages/p{package}"),
            Some(other) => format!("reference/r{}/packages/p{package}", other % 2),
        };
        names.push(format!("{folder}/package.json"));
    }
    for project in ["reference/r0", "reference/r1"] {
        for sign in ["LICENSE", "README.md", ".github/workflows/ci.yml"] {
            names.push(format!("{project}/{sign}"));
        }
    }
    let folders: Vec<String> = names[..PACKAGES]
        .iter()
        .map(|name| name.replace("package.json", "src"))
        .collect();
    let sources = (0..).zip(folders.iter().cycle());
    let left = FILES - names.len();
    names.extend(
        sources
            .take(left)
            .map(|(nth, folder)| format!("{folder}/{nth}.ts")),
    );
    names
}

#[cfg(target_os = "linux")]
fn with_the_files_it_opens<T>(
    top: &Path,
    folders: &BTreeSet<&Path>,
    run: impl FnOnce() -> T,
) -> (T, BTreeSet<String>) {
    use std::collections::BTreeMap;
    use std::mem::MaybeUninit;

    use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};

    let watch = inotify::init(CreateFlags::NONBLOCK).unwrap();
    let watched: BTreeMap<i32, &Path> = folders
        .iter()
        .map(|folder| {
            let at = inotify::add_watch(&watch, top.join(folder), WatchFlags::OPEN).unwrap();
            (at, *folder)
        })
        .collect();
    let ran = run();

    let mut opened: BTreeSet<String> = BTreeSet::new();
    let mut room = [MaybeUninit::uninit(); 1 << 16];
    let mut events = inotify::Reader::new(&watch, &mut room);
    loop {
        let event = match events.next() {
            Ok(event) => event,
            Err(rustix::io::Errno::AGAIN) => break,
            Err(error) => panic!("{error}"),
        };
        assert!(!event.events().contains(ReadFlags::QUEUE_OVERFLOW));
        if event.events().contains(ReadFlags::ISDIR) {
            continue;
        }
        let file = event.file_name().unwrap().to_str().unwrap();
        let folder = watched[&event.wd()];
        opened.insert(folder.join(file).to_str().unwrap().to_owned());
    }
    (ran, opened)
}

#[cfg(not(target_os = "linux"))]
fn with_the_files_it_opens<T>(
    _top: &Path,
    _folders: &BTreeSet<&Path>,
    _run: impl FnOnce() -> T,
) -> (T, BTreeSet<String>) {
    panic!("only Linux tells through inotify which files were opened")
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "sees through inotify which files are opened"
)]
fn of_forty_thousand_files_only_the_repositorys_own_package_files_are_opened() {
    let temp = tempfile::tempdir().unwrap();
    let top = temp.path().canonicalize().unwrap();
    git(&top, &["init", "-q"], "");
    let names = names();
    assert_eq!(names.len(), FILES);
    let folders: BTreeSet<&Path> = names
        .iter()
        .flat_map(|name| Path::new(name).ancestors().skip(1))
        .collect();
    for folder in &folders {
        std::fs::create_dir_all(top.join(folder)).unwrap();
    }
    for name in &names {
        std::fs::write(top.join(name), TEXT).unwrap();
    }
    let blob = git(&top, &["hash-object", "-w", "--stdin"], TEXT);
    let index: String = names
        .iter()
        .map(|name| format!("100644 {blob}\t{name}\n"))
        .collect();
    git(&top, &["update-index", "--index-info"], &index);

    let (listing, opened) = with_the_files_it_opens(&top, &folders, || list(&top).unwrap());
    let own: BTreeSet<String> = names[..OWN_PACKAGES].iter().cloned().collect();
    assert_eq!(own.difference(&opened).count(), 0, "{opened:?}");
    let others: Vec<&String> = opened.difference(&own).collect();
    assert!(others.len() <= OTHERS_OPENED_AT_MOST, "{others:?}");
    assert_eq!(listing.checks.len(), OWN_PACKAGES);
    let left_out: usize = listing.left_out.iter().map(|left| left.files).sum();
    assert_eq!(listing.left_out.len(), 2);
    assert!(left_out > FILES / 2, "{left_out}");
}
