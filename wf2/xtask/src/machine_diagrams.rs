use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

fn diagram_path(root: &Path, name: &str) -> PathBuf {
    root.join("machines").join(format!("{name}.mmd"))
}

pub fn stale_message(name: &str) -> String {
    format!("machines/{name}.mmd is out of date: run cargo xtask machines and review the diagram")
}

pub fn write(root: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(root.join("machines")).context("cannot create machines/")?;
    for (name, diagram) in machines::diagrams() {
        let path = diagram_path(root, name);
        std::fs::write(&path, diagram)
            .with_context(|| format!("cannot write {}", path.display()))?;
        println!("wrote machines/{name}.mmd");
    }
    Ok(())
}

pub fn check(root: &Path) -> anyhow::Result<()> {
    let stale: Vec<&str> = machines::diagrams()
        .into_iter()
        .filter(|(name, diagram)| {
            std::fs::read_to_string(diagram_path(root, name))
                .ok()
                .as_deref()
                != Some(diagram)
        })
        .map(|(name, _)| name)
        .collect();
    let mut problems: Vec<String> = stale.iter().map(|name| stale_message(name)).collect();
    problems.extend(orphans(root)?.iter().map(|file| orphan_message(file)));
    if problems.is_empty() {
        Ok(())
    } else {
        bail!("{}", problems.join("\n"))
    }
}

pub fn orphan_message(file: &str) -> String {
    format!("machines/{file} belongs to no machine: delete it")
}

fn orphans(root: &Path) -> anyhow::Result<Vec<String>> {
    let dir = root.join("machines");
    let mut files = Vec::new();
    for entry in
        std::fs::read_dir(&dir).with_context(|| format!("cannot read {}", dir.display()))?
    {
        files.push(entry?.file_name().to_string_lossy().into_owned());
    }
    let names: Vec<&str> = machines::diagrams()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    Ok(without_a_machine(files, &names))
}

fn without_a_machine(mut files: Vec<String>, machines: &[&str]) -> Vec<String> {
    files.retain(|file| {
        !machines
            .iter()
            .any(|name| file.strip_suffix(".mmd") == Some(*name))
    });
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::{orphan_message, without_a_machine};

    #[test]
    fn a_diagram_whose_machine_is_gone_is_an_orphan() {
        let files = vec![
            String::from("unit.mmd"),
            String::from("lane.mmd"),
            String::from("unit.png"),
        ];
        let orphans = without_a_machine(files, &["unit", "job"]);
        assert_eq!(orphans, vec!["lane.mmd", "unit.png"]);
        assert_eq!(
            orphan_message(&orphans[0]),
            "machines/lane.mmd belongs to no machine: delete it"
        );
    }
}
