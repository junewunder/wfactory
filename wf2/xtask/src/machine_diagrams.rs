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
    match stale.as_slice() {
        [] => Ok(()),
        names => bail!(
            "{}",
            names
                .iter()
                .map(|name| stale_message(name))
                .collect::<Vec<_>>()
                .join("\n")
        ),
    }
}
