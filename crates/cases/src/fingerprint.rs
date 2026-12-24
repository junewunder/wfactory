use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use toml::Spanned;

use crate::check::sealed_files;
use crate::given::Given;
use crate::journal::{self, Assignment};
use crate::manifest::{Manifest, Origin, SealedCheck};
use crate::synthetic::Synthetic;
use crate::{ASSIGNMENT_DIR, git};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Fingerprint {
    pub(crate) whole: String,
    assignment: String,
    given: String,
    base_tree: String,
    sealed_check: String,
}

#[derive(Deserialize)]
pub(crate) struct Places {
    whole: Spanned<String>,
    assignment: Spanned<String>,
    given: Spanned<String>,
    base_tree: Spanned<String>,
    sealed_check: Spanned<String>,
}

impl Places {
    pub(crate) fn filled(&self, text: &str, fingerprint: &Fingerprint) -> String {
        let mut places = [
            (self.whole.span(), &fingerprint.whole),
            (self.assignment.span(), &fingerprint.assignment),
            (self.given.span(), &fingerprint.given),
            (self.base_tree.span(), &fingerprint.base_tree),
            (self.sealed_check.span(), &fingerprint.sealed_check),
        ];
        places.sort_by_key(|(place, _)| std::cmp::Reverse(place.start));
        let mut filled = text.to_owned();
        for (place, digest) in places {
            filled.replace_range(place, &format!("\"{digest}\""));
        }
        filled
    }
}

impl Fingerprint {
    pub(crate) fn of_case(
        root: &Path,
        state_dir: &Path,
        manifest: &Manifest,
    ) -> anyhow::Result<Fingerprint> {
        manifest.refuse_short_revisions()?;
        let assignment = match &manifest.origin {
            Origin::Past(past) => {
                journal::assignment(state_dir, past, manifest.fingerprint.as_ref())?.assignment
            }
            Origin::Synthetic(synthetic) => synthetic.assignment(root)?,
        };
        Fingerprint::of(root, manifest, &assignment)
    }

    pub(crate) fn of(
        root: &Path,
        manifest: &Manifest,
        assignment: &Assignment,
    ) -> anyhow::Result<Fingerprint> {
        let base_tree = match &manifest.origin {
            Origin::Past(past) => {
                git::refuse_missing(root, "base", &past.base)?;
                git::tree_of(root, &past.base)?
            }
            Origin::Synthetic(synthetic) => synthetic.base_tree(root)?,
        };
        let files = digest_of_files(&assignment.files);
        let assignment_digest = match manifest.referred() {
            Some(referred) => digest_of(json!({ "gathered": files, "kept": referred.texts() })),
            None => files,
        };
        let given = digest_of(match manifest.synthetic().and_then(Synthetic::gate) {
            Some(gate) => json!({ "journaled": journaled(&assignment.given), "gate": gate }),
            None => journaled(&assignment.given),
        });
        let base_tree = digest_of(json!(base_tree));
        let sealed_check = digest_of(sealed(root, manifest)?);
        Ok(Fingerprint {
            whole: digest_of(json!([assignment_digest, given, base_tree, sealed_check])),
            assignment: assignment_digest,
            given,
            base_tree,
            sealed_check,
        })
    }

    pub(crate) fn of_its_files(&self) -> &str {
        &self.assignment
    }

    pub(crate) fn parts_that_differ(&self, other: &Fingerprint) -> Vec<&'static str> {
        let parts: Vec<&str> = [
            (ASSIGNMENT_DIR, &self.assignment, &other.assignment),
            (
                "record of what its session was given",
                &self.given,
                &other.given,
            ),
            ("base tree", &self.base_tree, &other.base_tree),
            ("sealed check", &self.sealed_check, &other.sealed_check),
        ]
        .into_iter()
        .filter(|(_, one, another)| one != another)
        .map(|(name, _, _)| name)
        .collect();
        match parts.is_empty() && self.whole != other.whole {
            true => vec!["fingerprint of the whole"],
            false => parts,
        }
    }
}

pub(crate) fn same_as_journaled(held: &Given, journal: &Given) -> bool {
    journaled(held) == journaled(journal)
}

fn journaled(given: &Given) -> Value {
    let Given {
        prompt,
        sent_prompt: _,
        ground_rules,
        read_first,
        may_run,
        may_start,
        time_limit,
        worker,
        provider,
        wf_build,
    } = given;
    let [
        prompt,
        ground_rules,
        read_first,
        may_run,
        may_start,
        time_limit,
        worker,
        provider,
        wf_build,
    ] = [
        prompt,
        ground_rules,
        read_first,
        may_run,
        may_start,
        time_limit,
        worker,
        provider,
        wf_build,
    ]
    .map(|field| field.known().map(|value| json!([value])));
    json!({
        "prompt": prompt,
        "ground_rules": ground_rules,
        "read_first": read_first,
        "may_run": may_run,
        "may_start": may_start,
        "time_limit": time_limit,
        "worker": worker,
        "provider": provider,
        "wf_build": wf_build,
    })
}

fn sealed(root: &Path, manifest: &Manifest) -> anyhow::Result<Value> {
    let Some(check) = &manifest.sealed_check else {
        return Ok(Value::Null);
    };
    let files: BTreeMap<&str, Value> = sealed_files(root, manifest, check)?
        .into_iter()
        .map(|sealed| {
            let content = digest(&sealed.file.content);
            (sealed.path, json!([sealed.file.executable, content]))
        })
        .collect();
    let SealedCheck {
        command,
        results,
        time_limit: _,
        files: _,
        revision: _,
    } = check;
    Ok(json!({ "command": command, "results": results, "files": files }))
}

pub(crate) fn digest_of_files(files: &BTreeMap<String, String>) -> String {
    let digests: BTreeMap<&str, String> = files
        .iter()
        .map(|(name, content)| (name.as_str(), digest(content.as_bytes())))
        .collect();
    digest_of(json!(digests))
}

fn digest_of(mut value: Value) -> String {
    value.sort_all_objects();
    digest(value.to_string().as_bytes())
}

fn digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}
