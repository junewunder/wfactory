use std::collections::BTreeSet;
use std::path::Path;

use anyhow::Context;
use wf::Hand;
use wf::first_look::WorkTree;

use crate::harness::{Kind, Parts};
use crate::kept::Keeping;
use crate::reading::CLAUDE_CODE;

const CODEX: &str = "codex";
const APPS: &[&str] = &[CLAUDE_CODE, CODEX];
const MODELS: &[&str] = &[
    "claude-fable-5-2",
    "claude-haiku-4-5",
    "claude-haiku-5-5",
    "claude-opus-4",
    "claude-opus-4-1",
    "claude-opus-4-5",
    "claude-opus-5-6",
    "claude-sonnet-4",
    "claude-sonnet-4-5",
    "claude-sonnet-5-6",
    "gpt-5",
    "gpt-5-codex",
];
const DIGITS_OF_A_DATE: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum About {
    App(String),
    Model(String),
    Check(String),
    Job(String),
    Guard(String),
    Guide(String),
    Tool(String),
    File(String),
    Friction { kind: &'static str, hash: [u8; 4] },
    Word(&'static str),
}

#[derive(Debug, Default)]
pub(crate) struct Public {
    pub checks: BTreeSet<String>,
    pub jobs: BTreeSet<String>,
    pub guards: BTreeSet<String>,
    pub guides: BTreeSet<String>,
    pub tools: BTreeSet<String>,
    pub files: BTreeSet<String>,
    pub has_a_default_branch: bool,
}

fn known_model(name: &str) -> Option<&'static str> {
    let undated = name
        .rsplit_once('-')
        .filter(|(_, date)| {
            date.len() == DIGITS_OF_A_DATE && date.bytes().all(|digit| digit.is_ascii_digit())
        })
        .map_or(name, |(model, _)| model);
    MODELS.iter().copied().find(|known| *known == undated)
}

struct Landed {
    tree: WorkTree,
    tip: String,
    files: BTreeSet<String>,
}

impl Landed {
    fn text_of(&self, file: &str) -> anyhow::Result<String> {
        let blob = format!("{}:{file}", self.tip);
        let text = self.tree.git(&["cat-file", "blob", &blob], None, None)?;
        Ok(String::from_utf8_lossy(&text).into_owned())
    }
}

fn landed_on_the_default_branch(hand: &Hand<'_, ()>) -> anyhow::Result<Option<Landed>> {
    let repo = hand.default_branch()?;
    let tree = WorkTree::around(&repo.root)
        .with_context(|| format!("{} is in no git checkout", repo.root.display()))?;
    let landed = format!("refs/remotes/{}/{}", repo.remote, repo.branch);
    let here = format!("refs/heads/{}", repo.branch);
    let known = tree.git(
        &["for-each-ref", "--format=%(refname)", &landed, &here],
        None,
        None,
    )?;
    let known = String::from_utf8_lossy(&known).into_owned();
    let Some(tip) = [landed, here]
        .into_iter()
        .find(|tip| known.lines().any(|name| name == tip))
    else {
        return Ok(None);
    };
    let listed = tree.git(
        &["ls-tree", "-r", "-z", "--name-only", "--full-tree", &tip],
        None,
        None,
    )?;
    let files = listed
        .split(|byte| *byte == 0)
        .filter_map(|path| std::str::from_utf8(path).ok())
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect();
    Ok(Some(Landed { tree, tip, files }))
}

impl Public {
    pub fn of<K: Keeping>(hand: &Hand<'_, ()>) -> anyhow::Result<Public> {
        let landed = landed_on_the_default_branch(hand)?;
        let has_a_default_branch = landed.is_some();
        let declared = match &landed {
            Some(landed) => hand.names_declared_in(&landed.files, |file| landed.text_of(file)),
            None => hand.names_declared_in(&BTreeSet::new(), |file| {
                anyhow::bail!("{file} is on no default branch")
            }),
        }?;
        let files = landed.map(|landed| landed.files).unwrap_or_default();
        let parts = Parts::with(K::HARNESS)?;
        let guides = files
            .iter()
            .filter(|file| parts.of(file).is_some_and(|part| part.kind == Kind::Guide))
            .filter_map(|file| Some(Path::new(file).file_stem()?.to_str()?.to_owned()))
            .collect();
        Ok(Public {
            checks: declared.checks,
            jobs: declared.jobs,
            guards: hand
                .guards()
                .iter()
                .map(|guard| guard.name.to_string())
                .collect(),
            guides,
            tools: declared.tools,
            files,
            has_a_default_branch,
        })
    }

    pub(super) fn shown(&self, about: &About) -> Option<String> {
        let listed = |names: &BTreeSet<String>, name: &String| names.get(name).cloned();
        match about {
            About::App(app) => APPS
                .iter()
                .find(|known| *known == app)
                .map(|known| (*known).to_owned()),
            About::Model(model) => known_model(model).map(str::to_owned),
            About::Check(name) => listed(&self.checks, name),
            About::Job(name) => listed(&self.jobs, name),
            About::Guard(name) => listed(&self.guards, name),
            About::Guide(name) => listed(&self.guides, name),
            About::Tool(name) => listed(&self.tools, name),
            About::File(path) => listed(&self.files, path),
            About::Friction { kind, hash } => {
                let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
                Some(format!("{kind}:{hash}"))
            }
            About::Word(word) => Some((*word).to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::known_model;

    #[test]
    fn a_model_is_named_without_its_date_and_only_when_it_is_known() {
        assert_eq!(known_model("claude-opus-5-6"), Some("claude-opus-5-6"));
        assert_eq!(
            known_model("claude-haiku-5-5-20260901"),
            Some("claude-haiku-5-5")
        );
        for private in ["quillons-model", "claude-opus-5-6-quillon", "20260901", ""] {
            assert_eq!(known_model(private), None, "{private}");
        }
    }
}
