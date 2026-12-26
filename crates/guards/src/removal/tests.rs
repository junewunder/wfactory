use std::path::PathBuf;

use wf::report::shell::everything_ran_with_folders_as_named;

use super::places::Search;
use super::*;

fn led_to(command: &str) -> Vec<String> {
    let environment = |name: &str| {
        let value = match name {
            "HOME" => "/home/someone",
            "CACHE" => "/cache",
            "RELATIVE" => "build",
            "EMPTY" => "",
            _ => return None,
        };
        Some(value.to_owned())
    };
    targets(
        command,
        &everything_ran_with_folders_as_named(command, Path::new("/")),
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
        Target::Pattern { from, pattern, .. } => format!("{} in {}", pattern, from.display()),
        Target::BeginsWithAnUnsetVariable {
            variable,
            comes_out,
        } => format!("{variable} unset: {comes_out}"),
        Target::AfterACdToAnUnsetVariable {
            variable,
            folder_comes_out,
            below_it,
        } => format!("{variable} unset: {below_it} in {folder_comes_out}"),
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
fn a_find_that_names_only_what_it_leaves_removes_nearly_everything() {
    for everything in [
        "find a ! -name b -delete",
        "find a -not -path './.git/*' -delete",
        "find -O3 a -mindepth 1 ! -name b -delete",
        "find a -name b -o -delete",
        "find a -name b -delete -o -delete",
        "find a -name .git -prune -o -type f -delete",
        "find a \\( -name b -o -type d \\) -delete",
        "find a ! \\( -name b -o -name c \\) -delete",
        "find a -name '*' -delete",
        "find a -print -delete",
    ] {
        assert_eq!(led_to(everything), ["/a"], "{everything}");
    }
    for part in [
        "find a ! ! -name b -delete",
        "find a -name b -not -name c -delete",
        "find a -name b -o -name c -delete",
        "find a -name b -delete -o -name c -delete",
        "find a \\( -name b -o -name c \\) -delete",
        "find a -name b \\( -type f -delete \\)",
        "find a -mindepth 1 -name -delete",
        "find a -name -delete -print",
    ] {
        assert!(led_to(part).is_empty(), "{part}");
    }
}

#[test]
fn a_path_that_begins_with_nothing_is_told_whatever_follows_or_changes_the_variable() {
    for (command, expected) in [
        ("ls | xargs -I{} rm -rf $S/{}", vec!["S unset: /{}"]),
        ("ls | xargs -I% rm -rf $S/%", vec!["S unset: /%"]),
        ("ls | xargs -I{} rm -rf {}/$S", vec![]),
        ("rm -rf ${S%/}/a", vec!["S unset: /a"]),
        ("rm -rf ${S:-}/a", vec!["S unset: /a"]),
        ("rm -rf ${S-$R}/a", vec!["S unset: /a"]),
        ("rm -rf ${S//b/c}/a", vec!["S unset: /a"]),
        (
            "rm -rf ${S[0]}/a ${S:0:2}/b",
            vec!["S unset: /a", "S unset: /b"],
        ),
        ("rm -rf ${S:+$S/}a", vec!["/a"]),
        ("rm -rf ${S:+-v} ${S:-} a", vec!["/a"]),
        ("rm -rf ${S:-b}/a ${S-$CACHE}/a", vec!["/b/a", "/cache/a"]),
        ("rm -rf ${S:?}/a ${S?}/a", vec![]),
        ("rm -rf ${S:=b}/a", vec![]),
        (
            "rm -rf ${CACHE%/}/a ${CACHE:?}/b",
            vec!["/cache/a", "/cache/b"],
        ),
        ("rm -rf ${CACHE#/}/a", vec![]),
    ] {
        assert_eq!(led_to(command), expected, "{command}");
    }
}

#[test]
fn braces_and_the_folder_a_cd_leads_to_are_worked_out_before_the_path() {
    for (command, expected) in [
        ("rm -rf {a,../b/c}", vec!["/a", "/../b/c"]),
        (
            "rm -rf ~/{a/b,c}",
            vec!["/home/someone/a/b", "/home/someone/c"],
        ),
        ("rm -rf {a,$S/b}", vec!["/a", "S unset: /b"]),
        ("rm -rf /a/{b,c*}", vec!["/a/b", "a/c* in /"]),
        ("cd $HOME && rm -rf *", vec!["/home/someone/ followed"]),
        (
            "cd \"${HOME}/a\" && cd b; rm -rf c /d",
            vec!["/home/someone/a/b/c", "/d"],
        ),
        ("cd $S && rm -rf *", vec!["S unset: * in "]),
        (
            "cd $S/a && rm -rf ./b $CACHE/c",
            vec!["S unset: ./b in /a", "/cache/c"],
        ),
        ("cd $S && find . -name a -delete", vec!["S unset: . in "]),
        ("(cd $S; ls); rm -rf a", vec!["/a"]),
        ("cd $(mktemp -d) && rm -rf *", vec![]),
        ("cd ${S:?} && rm -rf *", vec![]),
        ("for d in a b; do cd $d; rm -rf *; done", vec![]),
    ] {
        assert_eq!(led_to(command), expected, "{command}");
    }
}

#[test]
fn each_cd_expands_variables_from_where_the_shell_stands() {
    for (command, expected) in [
        ("cd /usr; cd $RELATIVE; rm -rf a", vec!["/usr/build/a"]),
        (
            "cd $HOME; cd \"$PWD/src\"; rm -rf a",
            vec!["/home/someone/src/a"],
        ),
        ("cd $RELATIVE; cd src; rm -rf a", vec!["/build/src/a"]),
        (
            "cd $RELATIVE; (cd /usr); sh -c 'rm -rf a'",
            vec!["/build/a"],
        ),
        ("cd $(mktemp -d); cd ${S:-..}; rm -rf a", vec![]),
        (
            "cd $(mktemp -d); cd $HOME; rm -rf a",
            vec!["/home/someone/a"],
        ),
    ] {
        assert_eq!(led_to(command), expected, "{command}");
    }
}

#[test]
fn repeated_cds_cannot_double_the_size_of_pwd_without_limit() {
    let command = "cd /usr; ".to_owned() + &"cd $PWD$PWD; ".repeat(16) + "rm -rf a";
    assert!(led_to(&command).is_empty());
}

#[test]
fn looking_for_repositories_stops_at_a_number_of_entries() {
    let made = tempfile::tempdir().unwrap();
    let top = made.path().canonicalize().unwrap();
    for number in 0..50 {
        std::fs::create_dir_all(top.join(format!("{number}/a"))).unwrap();
    }
    std::fs::create_dir_all(top.join("0/a/repository/.git/refs")).unwrap();
    let looked = |most: usize| {
        let mut search = Search::through(vec![top.clone()], most);
        let found: Vec<PathBuf> = search.by_ref().map(|found| found.folder).collect();
        (found, most - search.entries_left())
    };
    assert_eq!(looked(1_000).0, [top.join("0/a/repository")]);
    for most in [0, 1, 50, 70] {
        assert_eq!(looked(most), (vec![], most));
    }
}

#[test]
fn every_place_is_looked_at_itself_before_any_is_read_deeper() {
    let made = tempfile::tempdir().unwrap();
    let top = made.path().canonicalize().unwrap();
    for name in ["many/1", "many/2", "many/3", "last/.git/refs"] {
        std::fs::create_dir_all(top.join(name)).unwrap();
    }
    let places = ["many", "last"].map(|name| top.join(name)).to_vec();
    let found: Vec<PathBuf> = Search::through(places, 2)
        .map(|found| found.folder)
        .collect();
    assert_eq!(found, [top.join("last")]);
}
