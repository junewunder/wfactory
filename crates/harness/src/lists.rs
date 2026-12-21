use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

use wf::{Resolver, Stop};

pub fn resolver() -> Result<Resolver, Stop> {
    Ok(Resolver::new(
        "lists",
        [
            "crates/store/src/schema.rs",
            "crates/machines/src/lib.rs",
            "Cargo.toml",
            "crates/harness/Cargo.toml",
            "crates/harness/src/main.rs",
            "xtask/src/main.rs",
        ],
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
    if !path.symlink_metadata()?.is_file() {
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
    let Some(joined) = additions(&content, count) else {
        return Ok(());
    };
    let newline_style = match joined.split_inclusive('\n').next() {
        Some(first) if first.ends_with("\r\n") => "Windows",
        _ => "Unix",
    };
    fs::write(path, joined)?;
    if file.ends_with(".rs")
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

fn is_marker(line: &str, marker: &str) -> bool {
    line.strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        == Some(marker)
}

fn additions(content: &str, mut count: i32) -> Option<String> {
    let mut joined = String::new();
    let mut lines = content.split_inclusive('\n');
    while let Some(line) = lines.next() {
        if is_marker(line, "<<<<<<< base") {
            count -= 1;
            for entry in lines.by_ref() {
                if is_marker(entry, "||||||| ancestor") {
                    break;
                }
                joined.push_str(entry);
            }
            if !is_marker(lines.next()?, "=======") {
                return None;
            }
            loop {
                let entry = lines.next()?;
                if is_marker(entry, ">>>>>>> pr") {
                    break;
                }
                joined.push_str(entry);
            }
        } else {
            joined.push_str(line);
        }
    }
    (count == 0).then_some(joined)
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
}
