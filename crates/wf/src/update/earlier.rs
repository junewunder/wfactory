use std::path::Path;

use anyhow::{Context, bail};

use super::{ASKING_LIMIT, History, WHOLE};
use crate::checks::{resolve, short};
use crate::wf_source::{Manifests, Source};

const WF: &str = "crates/wf";
const API_LISTING: &str = "crates/wf/api.txt";
const FACTORY_SOURCE: &str = "crates/wf/src/factory.rs";

pub struct Earlier {
    pub commit: String,
    pub api_listing: String,
}

impl Earlier {
    pub fn wf(top: &Path, manifest: &str, revision: &str) -> anyhow::Result<Earlier> {
        match Source::read(&Manifests::InCheckout(top), manifest)? {
            Source::Folder(folder) => {
                let commit = resolve(top, revision)?.with_context(|| {
                    format!(
                        "{revision:?} names no commit of {}: {manifest} builds wf from the folder {folder}, so give --since a commit, a tag or a branch of this repository",
                        top.display()
                    )
                })?;
                Earlier::at(top, commit)
            }
            Source::Commit(pin) => {
                let history = History::cloned(&pin.repository, &WHOLE)?;
                let commit = history.commit(revision)?.with_context(|| {
                    format!(
                        "{revision:?} names no commit of {}: give --since a commit's id, a tag or a branch there",
                        pin.repository
                    )
                })?;
                Earlier::at(&history.repository(), commit)
            }
        }
    }

    fn at(repository: &Path, commit: String) -> anyhow::Result<Earlier> {
        let git = lane::Git::limited_to(ASKING_LIMIT);
        let holds = |path: &str| -> anyhow::Result<bool> {
            let object = format!("{commit}:{path}");
            Ok(git.ran(repository, &["cat-file", "-e", &object])?.code == Some(0))
        };
        if !holds(WF)? {
            bail!(
                "{} holds no {WF}, so it is no revision of wf that can be compared with: give --since a later one",
                short(&commit)
            );
        }
        let shown = |path: &str| git.run(repository, &["show", &format!("{commit}:{path}")]);
        let api_listing = if holds(API_LISTING)? {
            shown(API_LISTING)?
        } else if holds(FACTORY_SOURCE)? {
            methods_listed_from(&shown(FACTORY_SOURCE)?)
        } else {
            String::new()
        };
        Ok(Earlier {
            commit,
            api_listing,
        })
    }
}

fn methods_listed_from(factory_source: &str) -> String {
    let mut in_factory = false;
    let mut listing = String::new();
    for line in factory_source.lines() {
        match line {
            "impl Factory {" => in_factory = true,
            "}" => in_factory = false,
            _ => {
                if in_factory && let Some(method) = line.strip_prefix("    pub fn ") {
                    listing.push_str("fn Factory::");
                    listing.push_str(method);
                    listing.push('\n');
                }
            }
        }
    }
    listing
}
