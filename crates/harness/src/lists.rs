mod names;

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

use wf::{Resolver, Stop};

use names::Rendered;

const LISTS_OF_LINES: [&str; 6] = [
    "crates/store/src/schema.rs",
    "crates/machines/src/lib.rs",
    "Cargo.toml",
    "crates/harness/Cargo.toml",
    "crates/harness/src/main.rs",
    "xtask/src/main.rs",
];
const LISTS_OF_NAMES: &str = "**/*.rs";

pub fn resolver() -> Result<Resolver, Stop> {
    Ok(Resolver::new(
        "lists",
        LISTS_OF_LINES.into_iter().chain([LISTS_OF_NAMES]),
        resolve,
    )?)
}

fn resolve(tree: &Path, files: &[String]) -> Result<(), String> {
    for file in files {
        settle(tree, file).map_err(|why| format!("{file}: {why}"))?;
    }
    Ok(())
}

fn settle(tree: &Path, file: &str) -> io::Result<()> {
    let path = tree.join(file);
    if !path.symlink_metadata().is_ok_and(|found| found.is_file()) {
        return Ok(());
    }
    let merged = Command::new("git")
        .current_dir(tree)
        .args([
            "merge-file",
            "--object-id",
            "--stdout",
            "--diff3",
            "-L",
            "base",
            "-L",
            "ancestor",
            "-L",
            "pr",
            &format!(":3:{file}"),
            &format!(":1:{file}"),
            &format!(":2:{file}"),
        ])
        .output()?;
    let Some(count @ 1..=127) = merged.status.code() else {
        return Ok(());
    };
    let Ok(content) = String::from_utf8(merged.stdout) else {
        return Ok(());
    };
    let of_names = file.ends_with(".rs");
    let Some(joined) = pieces(&content, count)
        .and_then(|pieces| joined(pieces, LISTS_OF_LINES.contains(&file), of_names))
    else {
        return Ok(());
    };
    if of_names {
        let [base, ancestor, pr] = [3, 1, 2].map(|stage| staged(tree, stage, file));
        if !names::hold_in_whole_file(&joined.text, [&base?, &ancestor?, &pr?]) {
            return Ok(());
        }
    }
    let newline_style = match content.split_inclusive('\n').next() {
        Some(first) if first.ends_with("\r\n") => "Windows",
        _ => "Unix",
    };
    fs::write(&path, joined.text)?;
    if of_names
        && !Command::new("rustfmt")
            .current_dir(tree)
            .args(["--edition", "2024", "--config"])
            .arg(format!("skip_children=true,newline_style={newline_style}"))
            .arg(file)
            .status()?
            .success()
    {
        return Ok(());
    }
    let formatted = fs::read_to_string(path)?;
    if joined
        .unformatted
        .iter()
        .any(|line| formatted.contains(line))
    {
        return Ok(());
    }
    if !Command::new("git")
        .current_dir(tree)
        .args(["add", "--", file])
        .status()?
        .success()
    {
        return Err(io::Error::other("git add failed"));
    }
    Ok(())
}

fn staged(tree: &Path, stage: u8, file: &str) -> io::Result<String> {
    let shown = Command::new("git")
        .current_dir(tree)
        .args(["cat-file", "blob", &format!(":{stage}:{file}")])
        .output()?;
    if !shown.status.success() {
        return Err(io::Error::other("git cat-file failed"));
    }
    Ok(String::from_utf8_lossy(&shown.stdout).into_owned())
}

fn is_marker(line: &str, marker: &str) -> bool {
    line.strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        == Some(marker)
}

enum Piece {
    Agreed(String),
    Conflict {
        base: String,
        ancestor: String,
        pr: String,
    },
}

fn pieces(content: &str, mut count: i32) -> Option<Vec<Piece>> {
    let mut pieces = Vec::new();
    let mut agreed = String::new();
    let mut lines = content.split_inclusive('\n');
    while let Some(line) = lines.next() {
        if !is_marker(line, "<<<<<<< base") {
            agreed.push_str(line);
            continue;
        }
        count -= 1;
        pieces.push(Piece::Agreed(std::mem::take(&mut agreed)));
        let mut until = |marker: &str| {
            let mut side = String::new();
            loop {
                let line = lines.next()?;
                if is_marker(line, marker) {
                    return Some(side);
                }
                side.push_str(line);
            }
        };
        pieces.push(Piece::Conflict {
            base: until("||||||| ancestor")?,
            ancestor: until("=======")?,
            pr: until(">>>>>>> pr")?,
        });
    }
    pieces.push(Piece::Agreed(agreed));
    (count == 0).then_some(pieces)
}

fn joined(pieces: Vec<Piece>, of_lines: bool, of_names: bool) -> Option<Rendered> {
    let mut joined = Rendered {
        text: String::new(),
        unformatted: Vec::new(),
    };
    let only_additions = pieces.iter().all(|piece| match piece {
        Piece::Agreed(_) => true,
        Piece::Conflict { ancestor, .. } => ancestor.is_empty(),
    });
    let mut pieces = VecDeque::from(pieces);
    while let Some(piece) = pieces.pop_front() {
        let (base, ancestor, pr) = match piece {
            Piece::Agreed(text) => {
                joined.text.push_str(&text);
                continue;
            }
            Piece::Conflict { base, ancestor, pr } => (base, ancestor, pr),
        };
        if of_names && let Some(list) = merged_names(&joined.text, [&base, &ancestor, &pr], &pieces)
        {
            joined.text.truncate(list.start);
            joined.text.push_str(&list.rendered.text);
            joined.unformatted.extend(list.rendered.unformatted);
            pieces.drain(..list.pieces_used);
            pieces.push_front(Piece::Agreed(list.rest));
        } else if of_lines && only_additions {
            joined.text.push_str(&base);
            joined.text.push_str(&pr);
        } else {
            return None;
        }
    }
    Some(joined)
}

struct NameList {
    start: usize,
    rendered: Rendered,
    pieces_used: usize,
    rest: String,
}

fn merged_names(before: &str, conflict: [&str; 3], after: &VecDeque<Piece>) -> Option<NameList> {
    let start = names::start_of_open_item(before)?;
    let mut sides = conflict.map(|side| format!("{}{side}", &before[start..]));
    let mut pieces_used = 0;
    let mut rest = String::new();
    while !sides.iter().all(|side| ends_an_item(side)) {
        let more = match after.get(pieces_used)? {
            Piece::Agreed(text) => {
                let (within, beyond) = match text.find(';') {
                    Some(end) => {
                        let line = text[end..].find('\n').map_or(text.len(), |at| end + at + 1);
                        text.split_at(line)
                    }
                    None => (text.as_str(), ""),
                };
                rest = beyond.to_owned();
                [within; 3]
            }
            Piece::Conflict { base, ancestor, pr } => [base, ancestor, pr].map(String::as_str),
        };
        for (side, more) in sides.iter_mut().zip(more) {
            side.push_str(more);
        }
        pieces_used += 1;
        if !rest.is_empty() {
            break;
        }
    }
    let [base, ancestor, pr] = &sides;
    Some(NameList {
        start,
        rendered: names::merged([base, ancestor, pr])?,
        pieces_used,
        rest,
    })
}

fn ends_an_item(side: &str) -> bool {
    let side = side.trim_end();
    side.is_empty() || side.ends_with(';')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_list_insertions_are_staged_base_first_then_formatted() -> wf::anyhow::Result<()> {
        settles_only_insertions_in_files_ending_lines_with("\n")
    }

    #[test]
    fn crlf_list_insertions_are_staged_base_first_and_stay_crlf() -> wf::anyhow::Result<()> {
        settles_only_insertions_in_files_ending_lines_with("\r\n")
    }

    fn settles_only_insertions_in_files_ending_lines_with(ending: &str) -> wf::anyhow::Result<()> {
        let with_ending = |text: &str| text.replace('\n', ending);
        let dir = tempfile::tempdir()?;
        let tree = dir.path();
        let git = |args: &[&str]| {
            Command::new("git")
                .current_dir(tree)
                .args([
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid",
                ])
                .args(args)
                .output()
        };
        let run = |args: &[&str]| -> io::Result<String> {
            let output = git(args)?;
            assert!(
                output.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        };
        let modules = "xtask/src/main.rs";
        let edited = "crates/harness/Cargo.toml";
        let outside = "other/Cargo.toml";
        let list = "Cargo.toml";
        let files = [list, modules, edited, outside];
        for file in files {
            fs::create_dir_all(tree.join(file).parent().unwrap_or(tree))?;
        }
        let commit =
            |name: &str, dependency: &str, module: &str, entries: &str| -> io::Result<()> {
                for file in [list, outside] {
                    fs::write(
                        tree.join(file),
                        with_ending(&format!("[dependencies]\noriginal = \"1\"\n{dependency}")),
                    )?;
                }
                fs::write(
                    tree.join(modules),
                    with_ending(&format!("mod first;\nmod original;\n{module}")),
                )?;
                fs::write(tree.join(edited), with_ending(entries))?;
                run(&["add", "."])?;
                run(&["commit", "-qm", name])?;
                Ok(())
            };
        run(&["init", "-q", "-b", "base"])?;
        run(&["config", "core.autocrlf", "false"])?;
        commit("original", "", "", "old = 1\n")?;
        run(&["switch", "-qc", "pr"])?;
        commit(
            "apple",
            "apple = \"1\"\n",
            "mod apple;\n",
            "old = 1\nnew = 1\n",
        )?;
        run(&["switch", "base"])?;
        commit("zebra", "zebra = \"1\"\n", "mod zebra;\n", "old = 2\n")?;
        run(&["switch", "pr"])?;
        assert_eq!(git(&["merge", "base"])?.status.code(), Some(1));
        let resolver = resolver()?;
        let handed: Vec<_> = files
            .into_iter()
            .filter(|file| resolver.settles(file))
            .map(String::from)
            .collect();
        assert_eq!(handed, [list, modules, edited]);
        let untouched = [edited, outside].map(|file| fs::read(tree.join(file)));
        let children = [
            ("xtask/src/apple.rs", "<<<<<<< HEAD\nfn apple() {}\n"),
            ("xtask/src/zebra.rs", "fn   zebra( ) {}\n"),
        ];
        for (child, content) in children {
            fs::write(tree.join(child), content)?;
        }
        resolve(tree, &handed).map_err(io::Error::other)?;
        for (child, content) in children {
            assert_eq!(fs::read_to_string(tree.join(child))?, content);
        }
        assert_eq!(
            run(&["show", ":Cargo.toml"])?,
            with_ending("[dependencies]\noriginal = \"1\"\nzebra = \"1\"\napple = \"1\"\n")
        );
        assert_eq!(
            run(&["show", ":xtask/src/main.rs"])?,
            with_ending("mod apple;\nmod first;\nmod original;\nmod zebra;\n")
        );
        for (file, before) in [edited, outside].into_iter().zip(untouched) {
            assert_eq!(fs::read(tree.join(file))?, before?);
            assert!(!run(&["ls-files", "-u", file])?.is_empty());
        }
        Ok(())
    }

    const LISTED: &str = "crates/any/src/lib.rs";
    const LISTED_WITH_LINES: &str = "crates/harness/src/main.rs";

    fn git(tree: &Path, args: &[&str]) -> io::Result<String> {
        let output = Command::new("git").current_dir(tree).args(args).output()?;
        assert!(output.status.success(), "{args:?}: {output:?}");
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn unmerge(tree: &Path, file: &str, stages: &[(u8, &str)]) -> io::Result<()> {
        fs::create_dir_all(tree.join(file).parent().unwrap_or(tree))?;
        let mut entries = String::new();
        for (stage, content) in stages {
            fs::write(tree.join(file), content)?;
            let object = git(tree, &["hash-object", "-w", file])?;
            entries.push_str(&format!("100644 {} {stage}\t{file}\n", object.trim()));
        }
        let listed = tree.join("stages");
        fs::write(&listed, entries)?;
        assert!(
            Command::new("git")
                .current_dir(tree)
                .args(["update-index", "--index-info"])
                .stdin(fs::File::open(listed)?)
                .status()?
                .success()
        );
        Ok(())
    }

    fn settled(ancestor: &str, base: &str, pr: &str) -> io::Result<Option<String>> {
        settled_in(LISTED, ancestor, base, pr)
    }

    fn settled_in(file: &str, ancestor: &str, base: &str, pr: &str) -> io::Result<Option<String>> {
        let dir = tempfile::tempdir()?;
        let tree = dir.path();
        git(tree, &["init", "-q"])?;
        git(tree, &["config", "core.autocrlf", "false"])?;
        unmerge(tree, file, &[(1, ancestor), (3, base), (2, pr)])?;
        assert!(resolver().is_ok_and(|resolver| resolver.settles(file)));
        resolve(tree, &[String::from(file)]).map_err(io::Error::other)?;
        Ok(match git(tree, &["ls-files", "-u"])?.is_empty() {
            true => Some(git(tree, &["show", &format!(":{file}")])?),
            false => None,
        })
    }

    #[test]
    fn names_either_side_added_or_removed_hold_in_one_list() -> io::Result<()> {
        for ending in ["\n", "\r\n"] {
            let with_ending = |text: &str| text.replace('\n', ending);
            assert_eq!(
                settled(
                    &with_ending(
                        "pub use lane::{\n    alpha, bravo, charlie, delta, echo, foxtrot, golf, hotel, india, juliett, kilo, lima,\n    mike,\n};\n\nfn stays() {}\n"
                    ),
                    &with_ending(
                        "pub use lane::{\n    alpha, bravo, charlie, delta, echo, foxtrot, golf, hotel, india, juliett, juliett_two, kilo,\n    lima, mike,\n};\n\nfn stays() {}\n"
                    ),
                    &with_ending(
                        "pub use lane::{\n    alpha, charlie, delta, echo, foxtrot, golf, hotel, hotel_two, india, juliett, kilo, lima,\n    mike,\n};\n\nfn stays() {}\n"
                    ),
                )?,
                Some(with_ending(
                    "pub use lane::{\n    alpha, charlie, delta, echo, foxtrot, golf, hotel, hotel_two, india, juliett, juliett_two,\n    kilo, lima, mike,\n};\n\nfn stays() {}\n"
                )),
            );
        }
        Ok(())
    }

    #[test]
    fn use_and_mod_items_merge_by_heading_and_path() -> io::Result<()> {
        for (what, ancestor, base, pr, merged) in [
            (
                "whole items beside a list both changed",
                "use lane::{Clock, Cx};\nuse tracker::{Tracker, Unit};\n",
                "use lane::{Clock, Cx, Window};\nuse os::Observed;\nuse tracker::{Tracker, Unit};\n",
                "use lane::Clock;\nuse tracker::{On, Tracker, Unit};\n",
                "use lane::{Clock, Window};\nuse os::Observed;\nuse tracker::{On, Tracker, Unit};\n",
            ),
            (
                "two hunks inside one list",
                "use a::{\n    b::{one, two},\n    c::{four, three},\n    d::{five, six},\n    e,\n};\n",
                "use a::{\n    b::{one, two, zero},\n    c::{four, three},\n    d::{five, six},\n    e, f,\n};\n",
                "use a::{\n    b::{one},\n    c::{four, three},\n    d::{five, six},\n    e, g,\n};\n",
                "use a::{\n    b::{one, zero},\n    c::{four, three},\n    d::{five, six},\n    e, f, g,\n};\n",
            ),
            (
                "nested lists, a module itself, an alias and a glob",
                "use a::{b::C, d};\n",
                "use a::{b::{self, C}, d};\n",
                "use a::{b::{C, E as F}, d, g::*};\n",
                "use a::{\n    b::{self, C, E as F},\n    d,\n    g::*,\n};\n",
            ),
            (
                "one path under two visibilities",
                "pub use a::B;\n",
                "pub(crate) use a::B;\n",
                "pub use a::B;\nuse a::C;\n",
                "pub(crate) use a::B;\nuse a::C;\n",
            ),
            (
                "modules and the attribute above them",
                "mod kept;\n#[cfg(test)]\nmod removed;\n",
                "mod added;\nmod kept;\n#[cfg(test)]\nmod removed;\n#[cfg(test)]\nmod tried;\n",
                "mod also;\nmod kept;\n",
                "mod added;\nmod also;\nmod kept;\n#[cfg(test)]\nmod tried;\n",
            ),
            (
                "an attribute both sides agree on above the names they changed",
                "#[cfg(test)]\nuse a::B;\n\nfn stays() {}\n",
                "#[cfg(test)]\nuse a::{B, C};\n\nfn stays() {}\n",
                "#[cfg(test)]\nuse a::{B, D};\n\nfn stays() {}\n",
                "#[cfg(test)]\nuse a::{B, C, D};\n\nfn stays() {}\n",
            ),
        ] {
            assert_eq!(
                settled(ancestor, base, pr)?.as_deref(),
                Some(merged),
                "{what}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_hunk_that_holds_more_than_names_is_left_to_the_session() -> io::Result<()> {
        for (what, ancestor, base, pr) in [
            (
                "a function body",
                "use a::B;\n\nfn f() {\n    one();\n}\n",
                "use a::B;\n\nfn f() {\n    two();\n}\n",
                "use a::B;\n\nfn f() {\n    three();\n}\n",
            ),
            (
                "names in one hunk, a function body in another",
                "use a::B;\n\nfn f() {\n    one();\n}\n",
                "use a::{B, C};\n\nfn f() {\n    two();\n}\n",
                "use a::{B, D};\n\nfn f() {\n    three();\n}\n",
            ),
            (
                "names and a constant",
                "use a::B;\n",
                "use a::{B, C};\nconst X: u8 = 1;\n",
                "use a::{B, D};\n",
            ),
            (
                "a comment",
                "use a::B;\n",
                "use a::{B, C}; // why\n",
                "use a::{B, D};\n",
            ),
            (
                "groups with a blank line between them",
                "use a::B;\n",
                "use a::{B, C};\n\nuse e::F;\n",
                "use a::{B, D};\n",
            ),
            (
                "one name from two places",
                "use a::B;\n",
                "use a::B;\nuse c::Name;\n",
                "use a::B;\nuse d::Name;\n",
            ),
            (
                "text that only looks like names",
                "const T: &str = \"\nuse a::B;\n\";\n",
                "const T: &str = \"\nuse a::{B, C};\n\";\n",
                "const T: &str = \"\nuse a::{B, D};\n\";\n",
            ),
            (
                "a list both sides only added other lines to",
                "const L: [u8; 1] = [\n    1,\n];\n",
                "const L: [u8; 1] = [\n    1,\n    2,\n];\n",
                "const L: [u8; 1] = [\n    1,\n    3,\n];\n",
            ),
        ] {
            assert_eq!(settled(ancestor, base, pr)?, None, "{what}");
        }
        Ok(())
    }

    #[test]
    fn a_name_one_side_removed_stays_gone_when_the_other_side_moved_it() -> io::Result<()> {
        let ancestor = "pub use lane::Cx;\npub use lane::git::Git;\n";
        let moved = "pub use lane::git::Git;\npub use lane::{Cx, Error};\n";
        assert_eq!(
            settled(
                ancestor,
                "pub use lane::git::Git;\npub use lane::store::Store;\n",
                moved,
            )?,
            None
        );
        assert_eq!(
            settled(
                ancestor,
                "pub use lane::Cx;\npub use lane::git::Git;\npub use lane::store::Store;\n",
                moved,
            )?
            .as_deref(),
            Some(
                "pub use lane::git::Git;\npub use lane::store::Store;\npub use lane::{Cx, Error};\n"
            )
        );
        Ok(())
    }

    #[test]
    fn added_lines_are_both_kept_only_in_a_file_where_no_hunk_changed_a_line() -> io::Result<()> {
        let with_worker = |names: &str, worker: &str| {
            format!("use wf::{names};\n\nfn f() {{\n    one();\n{worker}    two();\n}}\n")
        };
        for (base_names, pr_names, both_kept) in [("B", "B", true), ("{B, C}", "{B, D}", false)] {
            assert_eq!(
                settled_in(
                    LISTED_WITH_LINES,
                    &with_worker("B", ""),
                    &with_worker(base_names, "    worker(1);\n"),
                    &with_worker(pr_names, "    worker(2);\n"),
                )?,
                both_kept.then(|| with_worker("B", "    worker(1);\n    worker(2);\n")),
            );
        }
        Ok(())
    }

    #[test]
    fn a_conflicted_path_with_no_file_does_not_keep_the_others_from_settling() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let tree = dir.path();
        let renamed_away = "crates/any/src/a.rs";
        git(tree, &["init", "-q"])?;
        unmerge(tree, renamed_away, &[(1, "fn f() {}\n")])?;
        fs::remove_file(tree.join(renamed_away))?;
        unmerge(
            tree,
            LISTED,
            &[
                (1, "use a::B;\n"),
                (3, "use a::{B, C};\n"),
                (2, "use a::{B, D};\n"),
            ],
        )?;
        resolve(tree, &[renamed_away, LISTED].map(String::from)).map_err(io::Error::other)?;
        assert_eq!(
            git(tree, &["show", &format!(":{LISTED}")])?,
            "use a::{B, C, D};\n"
        );
        assert!(!git(tree, &["ls-files", "-u", renamed_away])?.is_empty());
        Ok(())
    }
}
