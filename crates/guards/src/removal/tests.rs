use std::path::PathBuf;

use wf::report::shell::everything_ran_from;

use super::places::repositories_in;
use super::*;

fn led_to(command: &str) -> Vec<String> {
    let environment = |name: &str| {
        let value = match name {
            "HOME" => "/home/someone",
            "CACHE" => "/cache",
            "EMPTY" => "",
            _ => return None,
        };
        Some(value.to_owned())
    };
    targets(
        command,
        &everything_ran_from(command, Path::new("/")),
        &environment,
    )
    .into_iter()
    .map(|target| match target {
        Target::Path {
            path,
            follows_a_link,
        } => format!(
            "{}{}",
            path.display(),
            if follows_a_link { " followed" } else { "" }
        ),
        Target::BeginsWithAnUnsetVariable {
            variable,
            comes_out,
        } => format!("{variable} unset: {comes_out}"),
    })
    .collect()
}

#[test]
fn a_target_is_worked_out_with_the_variables_and_folder_of_the_call() {
    for (command, expected) in [
        ("rm -rf $S/x", vec!["S unset: /x"]),
        ("S=/tmp/a; rm -rf $S/x", vec!["/tmp/a/x"]),
        ("S=/tmp/a rm -rf $S/x", vec!["S unset: /x"]),
        ("rm -rf $EMPTY/x", vec!["EMPTY unset: /x"]),
        ("rm -rf ${S}", vec!["S unset: "]),
        ("rm -rf $CACHE/$S/x", vec!["/cache//x"]),
        ("rm -rf ~/$S", vec!["/home/someone/ followed"]),
        ("rm -rf $PWD/a $HOME", vec!["/a", "/home/someone"]),
        ("cd /usr && rm -rf lib ../a", vec!["/usr/lib", "/usr/../a"]),
        (
            "rm -rf a/ b/. c/*",
            vec!["/a/ followed", "/b/. followed", "/c followed"],
        ),
        ("D='a b'; rm -rf $D", vec!["/a", "/b"]),
        ("rm -rf a -- -r", vec!["/a", "/-r"]),
        ("rm -f a", vec![]),
        ("clean() { rm -rf $S/x; }; S=a; clean", vec![]),
        ("printf -v S a; rm -rf $S/x", vec![]),
        (": ${S:=a}; rm -rf $S/x", vec![]),
        ("rm -rf $1/x $TMPDIR/x $BASH_ENV/x", vec![]),
        ("T=$(cd .. && pwd); rm -rf $T/x", vec![]),
        ("ls | xargs -I% rm -rf /a/%", vec![]),
        ("find a b -delete", vec!["/a", "/b"]),
        ("find -L a -type f -delete", vec!["/a followed"]),
        ("find a -delete -name b", vec!["/a"]),
        ("find a -mtime +7 -delete", vec![]),
        ("rsync -a --delete a/ b", vec!["/b followed"]),
        ("rsync -a -e ssh --del h:a b/", vec!["/b/a followed"]),
        ("rsync -a a/ b", vec![]),
    ] {
        assert_eq!(led_to(command), expected, "{command}");
    }
}

#[test]
fn looking_for_repositories_stops_at_a_number_of_entries() {
    let made = tempfile::tempdir().unwrap();
    let top = made.path().canonicalize().unwrap();
    for number in 0..50 {
        std::fs::create_dir_all(top.join(format!("{number}/a"))).unwrap();
    }
    std::fs::create_dir_all(top.join("0/a/repository/.git")).unwrap();
    let whole = repositories_in(&top, 1_000);
    assert_eq!(
        whole.repositories,
        [PathBuf::from("0/a/repository")].map(|path| top.join(path))
    );
    for most in [0, 1, 50, 70] {
        let looked = repositories_in(&top, most);
        assert_eq!(looked.entries_read, most);
        assert!(looked.repositories.is_empty(), "{most}");
    }
}
