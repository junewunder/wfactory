#[cfg(test)]
mod additions;
mod budgets;
mod declarations;
mod entries;
mod machines;
mod manifest;
mod names;
mod prose;
mod syntax;

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use wf::{Resolver, Stop};

use names::Rendered;

const LISTS_OF_LINES: &[&str] = &[
    STORE_MIGRATIONS,
    machines::FILE,
    "crates/harness/src/main.rs",
    "crates/harness/tests/support/mod.rs",
    "xtask/src/main.rs",
    FRICTION_SUBCOMMANDS,
];
const STORE_MIGRATIONS: &str = "crates/store/src/schema.rs";
const FRICTION_SUBCOMMANDS: &str = "crates/mining/src/subcommands.rs";
const LISTS_OF_NAMES: &str = "**/*.rs";
const OVERSEERS_GUIDE: &str = "docs/overseer.md";
const REASONS_NOW_IN_COMMIT_MESSAGES: &str = "docs/decisions.md";

pub fn resolver() -> Result<Resolver, Stop> {
    Ok(Resolver::new(
        "lists",
        manifest::IN_WORKSPACE
            .into_iter()
            .chain([OVERSEERS_GUIDE])
            .chain(budgets::FILES)
            .chain([REASONS_NOW_IN_COMMIT_MESSAGES, LISTS_OF_NAMES]),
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
    if file == REASONS_NOW_IN_COMMIT_MESSAGES {
        return keep_deleted(tree, file);
    }
    let [Some(base), Some(ancestor), Some(pr)] = [
        staged(tree, 3, file)?,
        staged(tree, 1, file)?,
        staged(tree, 2, file)?,
    ] else {
        return Ok(());
    };
    let sides = [base.as_str(), ancestor.as_str(), pr.as_str()];
    if path.extension().is_some_and(|extension| extension == "rs") {
        return settle_code(tree, file, sides);
    }
    match merged_text(tree, file, sides)? {
        Some(settled) => {
            fs::write(&path, settled)?;
            stage(tree, file)
        }
        None => Ok(()),
    }
}

fn merged_text(tree: &Path, file: &str, sides: [&str; 3]) -> io::Result<Option<String>> {
    if file == OVERSEERS_GUIDE {
        return prose::merged(tree, sides);
    }
    Ok(if budgets::FILES.contains(&file) {
        merged_by_entry(sides, |sides| {
            budgets::merged(sides, |test| tree.join(test).is_file())
        })
    } else {
        merged_by_entry(sides, manifest::merged)
    })
}

fn merged_by_entry(
    sides: [&str; 3],
    merged: impl Fn([&str; 3]) -> Option<String>,
) -> Option<String> {
    let windows = |text: &str| text.replace('\n', "\r\n");
    let unix = sides.map(|side| side.replace("\r\n", "\n"));
    let sides_unix = unix.each_ref().map(String::as_str);
    if sides == sides_unix {
        merged(sides_unix)
    } else if sides == unix.each_ref().map(|side| windows(side)) {
        merged(sides_unix).map(|text| windows(&text))
    } else {
        None
    }
}

fn settle_code(tree: &Path, file: &str, sides: [&str; 3]) -> io::Result<()> {
    if file == machines::FILE && sides.into_iter().any(machines::has_a_list) {
        let Some(sides) = machines::with_one_list(sides) else {
            return Ok(());
        };
        return settle_lines(tree, file, sides.each_ref().map(String::as_str), 0);
    }
    settle_lines(tree, file, sides, 1)
}

fn settle_lines(
    tree: &Path,
    file: &str,
    sides: [&str; 3],
    fewest_conflicts: usize,
) -> io::Result<()> {
    let of_lines = LISTS_OF_LINES.contains(&file);
    let Some(pieces) = conflicts(tree, sides)? else {
        return Ok(());
    };
    let conflicts = pieces
        .iter()
        .filter(|piece| matches!(piece, Piece::Conflict { .. }))
        .count();
    if conflicts < fewest_conflicts {
        return Ok(());
    }
    if let Some(by_lines) = joined(pieces)
        && formatted_and_staged(tree, file, sides, &by_lines)?
    {
        return Ok(());
    }
    if let Some(by_name) = declarations::merged(tree, sides, of_lines)? {
        formatted_and_staged(tree, file, sides, &by_name)?;
    }
    Ok(())
}

fn conflicts(tree: &Path, sides: [&str; 3]) -> io::Result<Option<Vec<Piece>>> {
    let [base, ancestor, pr] = sides.map(|side| stored(tree, side));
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
            &base?,
            &ancestor?,
            &pr?,
        ])
        .output()?;
    let count = merged.status.code().filter(|count| *count <= 127);
    let content = String::from_utf8(merged.stdout).ok();
    Ok(count
        .zip(content)
        .and_then(|(count, content)| pieces(&content, count)))
}

fn formatted_and_staged(
    tree: &Path,
    file: &str,
    sides: [&str; 3],
    merged: &Rendered,
) -> io::Result<bool> {
    if !names::hold_in_whole_file(&merged.text, sides) {
        return Ok(false);
    }
    let newline_style = match sides[0].split_inclusive('\n').next() {
        Some(first) if first.ends_with("\r\n") => "Windows",
        _ => "Unix",
    };
    let path = tree.join(file);
    fs::write(&path, &merged.text)?;
    if !Command::new("rustfmt")
        .current_dir(tree)
        .args(["--edition", "2024", "--config"])
        .arg(format!("skip_children=true,newline_style={newline_style}"))
        .arg(file)
        .status()?
        .success()
    {
        return Ok(false);
    }
    let formatted = fs::read_to_string(path)?;
    if merged
        .unformatted
        .iter()
        .any(|line| formatted.contains(line))
    {
        return Ok(false);
    }
    stage(tree, file)?;
    Ok(true)
}

fn keep_deleted(tree: &Path, file: &str) -> io::Result<()> {
    let [base, ancestor, pr] = [
        staged(tree, 3, file)?,
        staged(tree, 1, file)?,
        staged(tree, 2, file)?,
    ];
    if base.is_some() || ancestor.is_none() || pr.is_none() {
        return Ok(());
    }
    if !Command::new("git")
        .current_dir(tree)
        .args(["rm", "-q", "-f", "--", file])
        .status()?
        .success()
    {
        return Err(io::Error::other("git rm failed"));
    }
    Ok(())
}

fn stage(tree: &Path, file: &str) -> io::Result<()> {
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

fn stored(tree: &Path, content: &str) -> io::Result<String> {
    let mut storing = Command::new("git")
        .current_dir(tree)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = storing.stdin.take() {
        stdin.write_all(content.as_bytes())?;
    }
    let stored = storing.wait_with_output()?;
    if !stored.status.success() {
        return Err(io::Error::other("git hash-object failed"));
    }
    Ok(String::from_utf8_lossy(&stored.stdout).trim().to_owned())
}

fn staged(tree: &Path, stage: u8, file: &str) -> io::Result<Option<String>> {
    let shown = Command::new("git")
        .current_dir(tree)
        .args(["cat-file", "blob", &format!(":{stage}:{file}")])
        .output()?;
    if !shown.status.success() {
        return Ok(None);
    }
    Ok(String::from_utf8(shown.stdout).ok())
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

fn joined(pieces: Vec<Piece>) -> Option<Rendered> {
    let mut joined = Rendered {
        text: String::new(),
        unformatted: Vec::new(),
    };
    let mut pieces = VecDeque::from(pieces);
    while let Some(piece) = pieces.pop_front() {
        let (base, ancestor, pr) = match piece {
            Piece::Agreed(text) => {
                joined.text.push_str(&text);
                continue;
            }
            Piece::Conflict { base, ancestor, pr } => (base, ancestor, pr),
        };
        let list = merged_names(&joined.text, [&base, &ancestor, &pr], &pieces)?;
        joined.text.truncate(list.start);
        joined.text.push_str(&list.rendered.text);
        joined.unformatted.extend(list.rendered.unformatted);
        pieces.drain(..list.pieces_used);
        pieces.push_front(Piece::Agreed(list.rest));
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
        let mut hash = vec![String::from("hash-object"), String::from("-w")];
        for (stage, content) in stages {
            let staged = format!(".git/stage-{stage}");
            fs::write(tree.join(&staged), content)?;
            fs::write(tree.join(file), content)?;
            hash.push(staged);
        }
        let hash: Vec<&str> = hash.iter().map(String::as_str).collect();
        let entries: String = git(tree, &hash)?
            .lines()
            .zip(stages)
            .map(|(object, (stage, _))| format!("100644 {object} {stage}\t{file}\n"))
            .collect();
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
        git(tree, &["init", "-q", "--template="])?;
        fs::OpenOptions::new()
            .append(true)
            .open(tree.join(".git/config"))?
            .write_all(b"[core]\n\tautocrlf = false\n")?;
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
                "a comment",
                "use a::B;\n",
                "use a::{B, C}; // why\n",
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
            )?
            .as_deref(),
            Some("pub use lane::Error;\npub use lane::git::Git;\npub use lane::store::Store;\n")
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
    fn statements_both_sides_added_are_both_kept_only_in_a_file_that_lists_them() -> io::Result<()>
    {
        let with_worker = |names: &str, worker: &str| {
            format!("use wf::{names};\n\nfn f() {{\n    one();\n{worker}    two();\n}}\n")
        };
        for (names, merged) in [(["B", "B"], "B"), (["{B, C}", "{B, D}"], "{B, C, D}")] {
            for (file, is_a_list) in [(LISTED_WITH_LINES, true), (LISTED, false)] {
                assert_eq!(
                    settled_in(
                        file,
                        &with_worker("B", ""),
                        &with_worker(names[0], "    worker(1);\n"),
                        &with_worker(names[1], "    worker(2);\n"),
                    )?,
                    is_a_list.then(|| with_worker(merged, "    worker(1);\n    worker(2);\n")),
                );
            }
        }
        Ok(())
    }

    #[test]
    fn what_a_listed_file_would_run_twice_or_in_another_order_is_left_to_the_session()
    -> io::Result<()> {
        let statements = |added: &str| format!("fn f() {{\n    one();\n{added}}}\n");
        let arms = |added: &str| {
            format!(
                "fn f() {{\n    match both {{\n        (A, B) => 1,\n{added}        _ => 0,\n    }}\n}}\n"
            )
        };
        let chain = |added: &str| {
            format!(
                "fn f() {{\n    let made = the_first_of_a_long_chain(1)\n        .the_second_of_a_long_chain(2)\n{added}        .the_last_of_a_long_chain(3);\n    last(made);\n}}\n"
            )
        };
        assert_eq!(
            settled_in(
                LISTED_WITH_LINES,
                &chain(""),
                &chain("        .tool(1)\n"),
                &chain("        .tool(2)\n"),
            )?,
            Some(chain("        .tool(1)\n        .tool(2)\n"))
        );
        for (what, ancestor, base, pr) in [
            (
                "a call both sides added",
                statements(""),
                statements("    tool(1);\n    tool(2);\n"),
                statements("    tool(1);\n    tool(3);\n"),
            ),
            (
                "a call both sides added within a block",
                statements("    if ready {\n        two();\n    }\n"),
                statements(
                    "    if ready {\n        two();\n        tool(1);\n        tool(2);\n    }\n",
                ),
                statements(
                    "    if ready {\n        two();\n        tool(1);\n        tool(3);\n    }\n",
                ),
            ),
            (
                "a link of a chain both sides added",
                chain(""),
                chain("        .tool(1)\n        .tool(2)\n"),
                chain("        .tool(1)\n        .tool(3)\n"),
            ),
            (
                "arms that match one value",
                arms(""),
                arms("        (Ready, _) => 1,\n"),
                arms("        (_, Cancel) => 2,\n"),
            ),
        ] {
            assert_eq!(
                settled_in(LISTED_WITH_LINES, &ancestor, &base, &pr)?,
                None,
                "{what}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_file_that_lists_lines_counts_none_of_them() -> io::Result<()> {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for file in LISTS_OF_LINES {
            let text = fs::read_to_string(source.join(file))?;
            let counted = text.lines().find(|line| {
                let is_a_list = line.contains("const ") && line.ends_with("] = [");
                is_a_list && line.contains("; ")
            });
            assert_eq!(
                counted, None,
                "two changes that each add an entry both rewrite the count in {file}: declare the list as a slice, `&[T] = &[`"
            );
        }
        Ok(())
    }

    fn with_subcommands(list: &str, added: &[&str]) -> io::Result<String> {
        let (modules, rest) = list.split_once("\n\n").ok_or_else(|| {
            io::Error::other(format!(
                "put a blank line after the pub mod lines in {FRICTION_SUBCOMMANDS}"
            ))
        })?;
        let mut modules: Vec<String> = modules.lines().map(String::from).collect();
        let mut entries = String::new();
        for name in added {
            let module = format!("pub mod {name};");
            modules.insert(modules.partition_point(|other| *other < module), module);
            entries.push_str(&format!("    {name}::SUBCOMMAND,\n"));
        }
        let rest = rest.replacen("\n];\n", &format!("\n{entries}];\n"), 1);
        Ok(format!("{}\n\n{rest}", modules.join("\n")))
    }

    #[test]
    fn two_branches_that_each_add_a_friction_subcommand_merge_with_both_there() -> io::Result<()> {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let list = fs::read_to_string(source.join(FRICTION_SUBCOMMANDS))?;
        for already_there in [&[][..], &["theirs_after"], &["yours_after"]] {
            both_additions_merge_into(&with_subcommands(&list, already_there)?)?;
        }
        Ok(())
    }

    fn with_migrations(source: &str, added: &[&str]) -> io::Result<String> {
        let moved = || {
            io::Error::other(format!(
                "find const MIGRATIONS and its closing line in {STORE_MIGRATIONS}"
            ))
        };
        let list = source.find("const MIGRATIONS:").ok_or_else(moved)?;
        let end = list + source[list..].find("\n];\n").ok_or_else(moved)? + 1;
        let entries: String = added
            .iter()
            .map(|name| {
                format!("    Migration {{\n        name: \"{name}\",\n        sql: \"\nCREATE TABLE {name} (\n  id INTEGER PRIMARY KEY\n) STRICT;\n\",\n        then: None,\n    }},\n")
            })
            .collect();
        Ok(format!("{}{entries}{}", &source[..end], &source[end..]))
    }

    #[test]
    fn two_branches_that_each_add_a_store_migration_merge_with_the_landed_one_first()
    -> io::Result<()> {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let before = fs::read_to_string(source.join(STORE_MIGRATIONS))?;
        for (landed, adds) in [("lamp", "door"), ("door", "lamp")] {
            let merged = settled_in(
                STORE_MIGRATIONS,
                &before,
                &with_migrations(&before, &[landed])?,
                &with_migrations(&before, &[adds])?,
            )?;
            assert!(
                merged == Some(with_migrations(&before, &[landed, adds])?),
                "{landed} landed first, so {adds} comes after it in {STORE_MIGRATIONS}, with nothing else moved"
            );
        }
        Ok(())
    }

    fn both_additions_merge_into(before: &str) -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let tree = dir.path();
        git(tree, &["init", "-q", "-b", "base"])?;
        for (setting, value) in [
            ("core.autocrlf", "false"),
            ("user.name", "test"),
            ("user.email", "test@example.invalid"),
        ] {
            git(tree, &["config", setting, value])?;
        }
        let own_file = |name: &str| format!("crates/mining/src/subcommands/{name}.rs");
        let commit = |message: &str, list: &str, added: Option<&str>| -> io::Result<()> {
            let list_file = tree.join(FRICTION_SUBCOMMANDS);
            fs::create_dir_all(list_file.with_extension(""))?;
            fs::write(list_file, list)?;
            if let Some(name) = added {
                fs::write(tree.join(own_file(name)), format!("fn {name}() {{}}\n"))?;
            }
            git(tree, &["add", "."])?;
            git(tree, &["commit", "-qm", message]).map(drop)
        };
        commit("before", before, None)?;
        git(tree, &["switch", "-qc", "pr"])?;
        commit("pr", &with_subcommands(before, &["yours"])?, Some("yours"))?;
        git(tree, &["switch", "-q", "base"])?;
        commit(
            "base",
            &with_subcommands(before, &["theirs"])?,
            Some("theirs"),
        )?;
        git(tree, &["switch", "-q", "pr"])?;
        let merge = Command::new("git")
            .current_dir(tree)
            .args(["merge", "-q", "base"])
            .output()?;
        assert_eq!(merge.status.code(), Some(1), "{merge:?}");
        assert_eq!(
            git(tree, &["diff", "--name-only", "--diff-filter=U"])?.trim(),
            FRICTION_SUBCOMMANDS
        );
        resolve(tree, &[String::from(FRICTION_SUBCOMMANDS)]).map_err(io::Error::other)?;
        assert_eq!(
            git(tree, &["ls-files", "-u"])?,
            "",
            "keep only the pub mod lines, one use and the list, one entry per line and no count, in {FRICTION_SUBCOMMANDS}"
        );
        git(tree, &["commit", "-qm", "merged"])?;
        assert_eq!(
            git(tree, &["show", &format!("HEAD:{FRICTION_SUBCOMMANDS}")])?,
            with_subcommands(before, &["theirs", "yours"])?,
            "keep the pub mod lines sorted and the list's entries one per line in {FRICTION_SUBCOMMANDS}; if they are, the resolver lost or moved a line"
        );
        for name in ["theirs", "yours"] {
            git(
                tree,
                &["cat-file", "-e", &format!("HEAD:{}", own_file(name))],
            )?;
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

    fn after_merging_each(
        listed: &str,
        pull_requests: &[(&str, &[&str])],
    ) -> wf::anyhow::Result<String> {
        let dir = tempfile::tempdir()?;
        let tree = dir.path();
        git(tree, &["init", "-q", "-b", "base"])?;
        for (setting, value) in [
            ("core.autocrlf", "false"),
            ("user.name", "test"),
            ("user.email", "test@example.invalid"),
        ] {
            git(tree, &["config", setting, value])?;
        }
        let commit = |message: &str| -> io::Result<()> {
            git(tree, &["add", "-A"])?;
            git(tree, &["commit", "-qm", message]).map(drop)
        };
        for file in ["a.rs", "b.rs", "c.rs", "d.rs", "e.rs"] {
            fs::write(tree.join(file), file)?;
        }
        fs::create_dir_all(tree.join("xtask"))?;
        fs::write(tree.join(budgets::FILE), listed)?;
        commit("listed")?;
        git(tree, &["tag", "listed"])?;
        let resolver = crate::resolvers()?
            .into_iter()
            .find(|resolver| resolver.settles(budgets::FILE))
            .ok_or_else(|| wf::anyhow::anyhow!("no resolver settles {}", budgets::FILE))?;
        for (number, (budgets, deleted)) in pull_requests.iter().enumerate() {
            let branch = format!("pr-{number}");
            git(tree, &["switch", "-qc", &branch, "listed"])?;
            fs::write(tree.join(budgets::FILE), budgets)?;
            for file in *deleted {
                fs::remove_file(tree.join(file))?;
            }
            commit(&branch)?;
            let merge = Command::new("git")
                .current_dir(tree)
                .args(["merge", "-q", "--no-edit", "base"])
                .output()?;
            if number > 0 {
                assert_eq!(merge.status.code(), Some(1), "{merge:?}");
                resolver
                    .resolve(tree, &[String::from(budgets::FILE)])
                    .map_err(io::Error::other)?;
                assert_eq!(git(tree, &["ls-files", "-u"])?, "");
                commit("merged")?;
            }
            git(tree, &["switch", "-q", "base"])?;
            git(tree, &["merge", "-q", "--ff-only", &branch])?;
        }
        Ok(git(tree, &["show", &format!("HEAD:{}", budgets::FILE)])?)
    }

    #[test]
    fn budgets_several_pull_requests_set_for_neighbouring_test_files_all_land()
    -> wf::anyhow::Result<()> {
        assert_eq!(
            after_merging_each(
                "\"a.rs\" = 20\n\"e.rs\" = 50\n",
                &[
                    ("\"a.rs\" = 20\n\"d.rs\" = 40\n\"e.rs\" = 50\n", &[]),
                    ("\"a.rs\" = 20\n\"b.rs\" = 30\n\"e.rs\" = 50\n", &[]),
                    ("\"a.rs\" = 20\n\"c.rs\" = 35\n\"e.rs\" = 60\n", &[]),
                ],
            )?,
            "\"a.rs\" = 20\n\"b.rs\" = 30\n\"c.rs\" = 35\n\"d.rs\" = 40\n\"e.rs\" = 60\n"
        );
        Ok(())
    }

    #[test]
    fn a_budget_both_sides_changed_is_the_larger_and_one_removed_stays_removed()
    -> wf::anyhow::Result<()> {
        let tree = tempfile::tempdir()?;
        for test in ["a.rs", "b.rs", "c.rs", "d.rs"] {
            fs::write(tree.path().join(test), "")?;
        }
        let listed = "\"a.rs\" = 20\n\"b.rs\" = 30\n\"c.rs\" = 40\n";
        for (what, one, other, merged) in [
            (
                "both changed one",
                "\"a.rs\" = 20\n\"b.rs\" = 33\n\"c.rs\" = 40\n",
                "\"a.rs\" = 20\n\"b.rs\" = 31\n\"c.rs\" = 40\n",
                "\"a.rs\" = 20\n\"b.rs\" = 33\n\"c.rs\" = 40\n",
            ),
            (
                "both added one",
                "\"a.rs\" = 20\n\"b.rs\" = 30\n\"c.rs\" = 40\n\"d.rs\" = 100\n",
                "\"a.rs\" = 20\n\"b.rs\" = 30\n\"c.rs\" = 40\n\"d.rs\" = 99\n",
                "\"a.rs\" = 20\n\"b.rs\" = 30\n\"c.rs\" = 40\n\"d.rs\" = 100\n",
            ),
            (
                "one lowered a number beside the line the other raised",
                "\"a.rs\" = 20\n\"b.rs\" = 17\n\"c.rs\" = 40\n",
                "\"a.rs\" = 20\n\"b.rs\" = 30\n\"c.rs\" = 45\n",
                "\"a.rs\" = 20\n\"b.rs\" = 17\n\"c.rs\" = 45\n",
            ),
            (
                "one removed a line beside the one the other changed",
                "\"a.rs\" = 20\n\"c.rs\" = 40\n",
                "\"a.rs\" = 20\n\"b.rs\" = 30\n\"c.rs\" = 45\n",
                "\"a.rs\" = 20\n\"c.rs\" = 45\n",
            ),
            (
                "both lowered what all may take together",
                "\"a.rs\" = 20\n\"b.rs\" = 25\n\"c.rs\" = 40\nmost_together = 85\n",
                "\"a.rs\" = 20\n\"b.rs\" = 30\n\"c.rs\" = 30\nmost_together = 80\n",
                "\"a.rs\" = 20\n\"b.rs\" = 25\n\"c.rs\" = 30\nmost_together = 80\n",
            ),
            (
                "one removed the line the other changed",
                "\"a.rs\" = 20\n\"c.rs\" = 40\n",
                "\"a.rs\" = 20\n\"b.rs\" = 31\n\"c.rs\" = 40\n",
                "\"a.rs\" = 20\n\"b.rs\" = 31\n\"c.rs\" = 40\n",
            ),
        ] {
            for [base, pr] in [[one, other], [other, one]] {
                assert_eq!(
                    merged_text(tree.path(), budgets::FILE, [base, listed, pr])?.as_deref(),
                    Some(merged),
                    "{what}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn a_budget_goes_with_the_test_file_one_side_deleted_though_the_other_changed_it()
    -> wf::anyhow::Result<()> {
        let deleted: (&str, &[&str]) = ("\"a.rs\" = 20\n", &["b.rs"]);
        let raised: (&str, &[&str]) = ("\"a.rs\" = 20\n\"b.rs\" = 31\n", &[]);
        for sides in [[deleted, raised], [raised, deleted]] {
            assert_eq!(
                after_merging_each("\"a.rs\" = 20\n\"b.rs\" = 30\n", &sides)?,
                "\"a.rs\" = 20\n"
            );
        }
        Ok(())
    }

    #[test]
    fn budgets_that_hold_more_than_a_number_a_line_are_left_to_the_session() -> io::Result<()> {
        let listed = "\"a.rs\" = 20\n";
        for other in [
            "# why\n\"a.rs\" = 21\n",
            "\"a.rs\" = 21 # why\n",
            "\"a.rs\" = 21\n\"a.rs\" = 22\n",
            "\"a.rs\" = \"slow\"\n",
            "[seconds]\n\"a.rs\" = 21\n",
        ] {
            for [base, pr] in [[other, "\"a.rs\" = 30\n"], ["\"a.rs\" = 30\n", other]] {
                in_each_line_ending(budgets::FILE, [listed, base, pr], None, other)?;
            }
        }
        Ok(())
    }

    #[test]
    fn the_budgets_this_repository_lists_are_read_and_written_back_as_they_are() -> io::Result<()> {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for file in budgets::FILES {
            let listed = fs::read_to_string(source.join(file))?;
            assert_eq!(
                budgets::merged([&listed; 3], |test| source.join(test).is_file()).as_ref(),
                Some(&listed),
                "keep {file} to one \"path\" = number a line, sorted by path, then most_together if it has one, with no comment or blank line: a merge settles nothing else in it"
            );
        }
        Ok(())
    }

    const CRATE: &str = "crates/any/Cargo.toml";

    fn in_each_line_ending(
        file: &str,
        [ancestor, base, pr]: [&str; 3],
        settled: Option<&str>,
        what: &str,
    ) -> io::Result<()> {
        let no_tree = Path::new("/no/work/tree");
        for ending in ["\n", "\r\n"] {
            let with_ending = |text: &str| text.replace('\n', ending);
            let [ancestor, base, pr] = [ancestor, base, pr].map(with_ending);
            let decided = if file.ends_with(".rs") {
                settled_in(file, &ancestor, &base, &pr)?
            } else {
                merged_text(no_tree, file, [&base, &ancestor, &pr])?
            };
            assert_eq!(decided, settled.map(with_ending), "{what}");
        }
        Ok(())
    }

    fn merged_after(
        on_branch: Option<&str>,
        on_pull_request: Option<&str>,
    ) -> wf::anyhow::Result<(Vec<String>, String)> {
        let dir = tempfile::tempdir()?;
        let tree = dir.path();
        git(tree, &["init", "-q", "-b", "base"])?;
        for (setting, value) in [
            ("user.name", "test"),
            ("user.email", "test@example.invalid"),
        ] {
            git(tree, &["config", setting, value])?;
        }
        let file = tree.join(REASONS_NOW_IN_COMMIT_MESSAGES);
        fs::create_dir_all(file.parent().unwrap_or(tree))?;
        fs::write(tree.join("docs/kept.md"), "Kept.\n")?;
        let commit = |content: Option<&str>| -> io::Result<()> {
            match content {
                Some(content) => fs::write(&file, content)?,
                None => fs::remove_file(&file)?,
            }
            git(tree, &["add", "-A"])?;
            git(tree, &["commit", "-qm", "change"]).map(drop)
        };
        commit(Some("# Why\n\n### First\n\nOne.\n"))?;
        git(tree, &["switch", "-qc", "pr"])?;
        commit(on_pull_request)?;
        git(tree, &["switch", "-q", "base"])?;
        commit(on_branch)?;
        git(tree, &["switch", "-q", "pr"])?;
        let merge = Command::new("git")
            .current_dir(tree)
            .args(["merge", "-q", "base"])
            .output()?;
        assert_eq!(merge.status.code(), Some(1), "{merge:?}");
        let resolver = resolver()?;
        assert!(resolver.settles(REASONS_NOW_IN_COMMIT_MESSAGES));
        resolver
            .resolve(tree, &[String::from(REASONS_NOW_IN_COMMIT_MESSAGES)])
            .map_err(io::Error::other)?;
        let listed = |args: &[&str]| -> io::Result<Vec<String>> {
            Ok(git(tree, args)?.lines().map(String::from).collect())
        };
        Ok((
            listed(&["ls-files"])?,
            listed(&["ls-files", "-u"])?.join("\n"),
        ))
    }

    #[test]
    fn the_reasons_file_stays_deleted_when_a_pull_request_changed_it() -> wf::anyhow::Result<()> {
        let with_an_entry = "# Why\n\n### First\n\nOne.\n\n### Second\n\nTwo.\n";
        let (files, unmerged) = merged_after(None, Some(with_an_entry))?;
        assert_eq!(unmerged, "");
        assert_eq!(files, ["docs/kept.md"]);
        Ok(())
    }

    #[test]
    fn the_reasons_file_is_left_to_the_session_while_the_branch_still_has_it()
    -> wf::anyhow::Result<()> {
        for on_pull_request in [None, Some("# Why\n\n### First\n\nTwo.\n")] {
            let (_, unmerged) =
                merged_after(Some("# Why\n\n### First\n\nThree.\n"), on_pull_request)?;
            assert!(unmerged.contains(REASONS_NOW_IN_COMMIT_MESSAGES));
        }
        Ok(())
    }

    #[test]
    fn dependencies_from_both_sides_stay_in_every_manifest_of_the_workspace() -> io::Result<()> {
        for file in [
            "Cargo.toml",
            CRATE,
            "examples/later/Cargo.toml",
            "xtask/Cargo.toml",
        ] {
            let [ancestor, base, pr] = [
                "[package]\nname = \"any\"\n\n[dependencies]\nkept.workspace = true\n",
                "[package]\nname = \"any\"\n\n[dependencies]\nkept.workspace = true\nzebra = { workspace = true, features = [\n    \"one\",\n] }\n\n[dev-dependencies]\nyak.workspace = true\n",
                "[package]\nname = \"any\"\n\n[dependencies]\nkept.workspace = true\napple.workspace = true\n\n[dev-dependencies]\nbear.workspace = true\n",
            ];
            let merged = "[package]\nname = \"any\"\n\n[dependencies]\nkept.workspace = true\nzebra = { workspace = true, features = [\n    \"one\",\n] }\napple.workspace = true\n\n[dev-dependencies]\nyak.workspace = true\nbear.workspace = true\n";
            in_each_line_ending(file, [ancestor, base, pr], Some(merged), file)?;
            assert_eq!(
                settled_in(file, ancestor, base, pr)?.as_deref(),
                Some(merged),
                "{file} is staged"
            );
        }
        Ok(())
    }

    #[test]
    fn the_manifests_settled_are_the_workspaces_own_and_those_of_its_members() {
        let workspace: toml::Table =
            toml::from_str(include_str!("../../../Cargo.toml")).unwrap_or_default();
        let members = workspace["workspace"]["members"].as_array();
        let manifests: Vec<String> = [String::from(manifest::FILE_NAME)]
            .into_iter()
            .chain(members.into_iter().flatten().map(|member| {
                format!(
                    "{}/{}",
                    member.as_str().unwrap_or_default(),
                    manifest::FILE_NAME
                )
            }))
            .collect();
        assert_eq!(
            manifests,
            manifest::IN_WORKSPACE,
            "Write in IN_WORKSPACE in crates/harness/src/lists/manifest.rs the manifest of each member the workspace's Cargo.toml lists: a merge settles the dependencies of no other"
        );
    }

    #[test]
    fn a_manifest_outside_the_workspace_is_not_handed_over() {
        assert!(resolver().is_ok_and(|resolver| {
            [
                "other/Cargo.toml",
                "crates/any/fixture/Cargo.toml",
                "docs/other.md",
                "docs/harness.md",
            ]
            .iter()
            .all(|file| !resolver.settles(file))
        }));
    }

    #[test]
    fn a_dependency_one_side_moved_to_another_table_moves() -> io::Result<()> {
        let ancestor =
            "[dependencies]\nkept.workspace = true\n\n[dev-dependencies]\nmoved.workspace = true\n";
        let moved = "[dependencies]\nkept.workspace = true\nmoved.workspace = true\n";
        let added_beside = "[dependencies]\nkept.workspace = true\nadded.workspace = true\n\n[dev-dependencies]\nmoved.workspace = true\ntried.workspace = true\n";
        let dev = "\n[dev-dependencies]\ntried.workspace = true\n";
        in_each_line_ending(
            CRATE,
            [ancestor, moved, added_beside],
            Some(&format!("{moved}added.workspace = true\n{dev}")),
            "moved by the base branch",
        )?;
        in_each_line_ending(
            CRATE,
            [ancestor, added_beside, moved],
            Some(&format!(
                "[dependencies]\nkept.workspace = true\nadded.workspace = true\nmoved.workspace = true\n{dev}"
            )),
            "moved by the pull request",
        )
    }

    #[test]
    fn a_dependency_the_two_sides_disagree_on_is_left_to_the_session() -> io::Result<()> {
        let ancestor = "[dependencies]\nkept.workspace = true\nold = { workspace = true, features = [\"a\"] }\n";
        let deleted = "[dependencies]\nkept.workspace = true\n";
        for (what, one, other) in [
            (
                "added with different features",
                format!("{ancestor}new = {{ workspace = true, features = [\"a\"] }}\n"),
                format!("{ancestor}new = {{ workspace = true, features = [\"b\"] }}\n"),
            ),
            (
                "added with different features in tables of its own",
                format!("{ancestor}\n[dependencies.new]\nworkspace = true\n"),
                format!("{ancestor}\n[dependencies.new]\nworkspace = true\nfeatures = [\"b\"]\n"),
            ),
            (
                "added inline and in a table of its own",
                format!("{ancestor}new.workspace = true\n"),
                format!("{ancestor}\n[dependencies.new]\nworkspace = true\n"),
            ),
            (
                "added to two tables",
                format!("{ancestor}new.workspace = true\n"),
                format!("{ancestor}\n[dev-dependencies]\nnew.workspace = true\n"),
            ),
            (
                "edited and deleted",
                ancestor.replace("\"a\"", "\"a\", \"b\""),
                String::from(deleted),
            ),
            (
                "edited and moved",
                ancestor.replace("\"a\"", "\"a\", \"b\""),
                format!(
                    "{deleted}\n[dev-dependencies]\nold = {{ workspace = true, features = [\"a\"] }}\n"
                ),
            ),
        ] {
            for [base, pr] in [[&one, &other], [&other, &one]] {
                in_each_line_ending(CRATE, [ancestor, base, pr], None, what)?;
            }
        }
        Ok(())
    }

    #[test]
    fn modules_from_both_sides_stay_indented_in_the_machines_list() -> io::Result<()> {
        let list = |import: &str, modules: &[&str]| {
            let modules: String = modules
                .iter()
                .map(|module| format!("    pub mod {module};\n"))
                .collect();
            format!(
                "use a::{import};\n\nmacro_rules! machines {{\n    () => {{}};\n}}\n\nmachines! {{\n{modules}}}\n\nfn stays() {{}}\n"
            )
        };
        for (what, imports, merged) in [
            ("in the list alone", ["B", "B", "B"], "B"),
            (
                "in the list and in an import",
                ["B", "{B, D}", "{B, C}"],
                "{B, C, D}",
            ),
        ] {
            let [ancestor, base, pr] = imports;
            in_each_line_ending(
                machines::FILE,
                [
                    &list(ancestor, &["unit", "gone", "job"]),
                    &list(base, &["unit", "gone", "job", "zebra"]),
                    &list(pr, &["unit", "job", "apple"]),
                ],
                Some(&list(merged, &["unit", "job", "zebra", "apple"])),
                what,
            )?;
        }
        Ok(())
    }
}
