use super::look::{BRANCHES, Look, REMOTE_BRANCHES, TAGS};
use super::{Act, Acts};
use crate::report::shell::options::{Options, Words};

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Push {
    pub remote: String,
    pub mirrors: bool,
    pub refs: Vec<PushedRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PushedRef {
    pub on_the_remote: String,
    pub change: RefChange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RefChange {
    Updates { from: String, force: Force },
    Deletes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Force {
    No,
    WithALease,
    Outright,
}

const PUSH: Options = Options(&[
    "verbose/v",
    "quiet/q",
    "repo=",
    "all",
    "branches",
    "mirror",
    "delete/d",
    "tags",
    "dry-run/n",
    "porcelain",
    "force/f",
    "force-with-lease?",
    "force-if-includes",
    "recurse-submodules=",
    "thin",
    "receive-pack=!",
    "exec=!",
    "set-upstream/u",
    "progress",
    "prune!",
    "no-verify",
    "follow-tags",
    "signed?",
    "atomic",
    "push-option/o=",
    "ipv4/4",
    "ipv6/6",
]);

const PUSHES_TO_THE_UPSTREAM: [&str; 2] = ["upstream", "tracking"];

struct Pushing<'a> {
    look: &'a Look,
    words: &'a Words,
    remote: String,
    branch: Option<String>,
    mirrors: bool,
}

pub(super) fn push(look: &Look, args: &[String]) -> Acts {
    let Some(words) = PUSH.read(args) else {
        return Ok(None);
    };
    if words.has("dry-run") {
        return Ok(Some(Vec::new()));
    }
    let branch = look.branch()?;
    let remote = match words
        .operands()
        .first()
        .map(String::as_str)
        .or(words.value("repo"))
    {
        Some(remote) => remote.to_owned(),
        None => remote_pushed_to(look, branch.as_deref())?,
    };
    let mirrors = words.has("mirror") || look.is_turned_on(&format!("remote.{remote}.mirror"))?;
    let pushing = Pushing {
        look,
        words: &words,
        remote,
        branch,
        mirrors,
    };
    let named = words.operands().get(1..).unwrap_or_default();
    let Some(refs) = pushing.refs(named)? else {
        return Ok(None);
    };
    Ok(Some(vec![Act::Pushes(Push {
        remote: pushing.remote,
        mirrors,
        refs,
    })]))
}

fn remote_pushed_to(look: &Look, branch: Option<&str>) -> anyhow::Result<String> {
    let of_the_branch = |key: &str| match branch {
        Some(branch) => look.setting(&format!("branch.{branch}.{key}")),
        None => Ok(None),
    };
    if let Some(remote) = of_the_branch("pushRemote")? {
        return Ok(remote);
    }
    if let Some(remote) = look.setting("remote.pushDefault")? {
        return Ok(remote);
    }
    if let Some(remote) = of_the_branch("remote")? {
        return Ok(remote);
    }
    Ok(match &look.remotes()?[..] {
        [only] => only.clone(),
        _ => String::from("origin"),
    })
}

type Refs = anyhow::Result<Option<Vec<PushedRef>>>;

impl Pushing<'_> {
    fn refs(&self, named: &[String]) -> Refs {
        if self.mirrors {
            let picks_refs = !named.is_empty()
                || self.words.has_any(&["all", "branches", "tags", "delete"])
                || !self.configured()?.is_empty();
            return if picks_refs {
                Ok(None)
            } else {
                self.each_of("refs/").map(Some)
            };
        }
        if self.words.has("delete") {
            if named.is_empty() || named.iter().any(|name| name.contains(':')) {
                return Ok(None);
            }
            return named
                .iter()
                .map(|name| self.deletes(name).map(Some))
                .collect();
        }
        let mut refs = Vec::new();
        if self.words.has_any(&["all", "branches"]) {
            refs.extend(self.each_of(BRANCHES)?);
        } else if !named.is_empty() {
            let Some(mapped) = self.as_configured(named)? else {
                return Ok(None);
            };
            let Some(named) = self.refspecs(&mapped)? else {
                return Ok(None);
            };
            refs.extend(named);
        } else if !self.words.has("tags") {
            return self.refs_by_default();
        }
        if self.words.has("tags") {
            refs.extend(self.each_of(TAGS)?);
        }
        Ok(Some(refs))
    }

    fn configured(&self) -> anyhow::Result<Vec<String>> {
        self.look.settings(&format!("remote.{}.push", self.remote))
    }

    fn as_configured(&self, named: &[String]) -> anyhow::Result<Option<Vec<String>>> {
        let configured = self.configured()?;
        let to_upstream = self
            .look
            .setting("push.default")?
            .is_some_and(|default| PUSHES_TO_THE_UPSTREAM.contains(&default.as_str()));
        let mut mapped = Vec::new();
        let mut named = named.iter();
        while let Some(refspec) = named.next() {
            if refspec == "tag" {
                let Some(tag) = named.next() else {
                    return Ok(None);
                };
                mapped.push(format!("{TAGS}{tag}"));
                continue;
            }
            let Some(full) = self.ref_called(refspec)? else {
                mapped.push(refspec.clone());
                continue;
            };
            if configured.iter().any(|refspec| refspec.starts_with('^')) {
                return Ok(None);
            }
            if let Some(refspec) = configured.iter().find_map(|by| mapped_by(by, &full)) {
                mapped.push(refspec);
                continue;
            }
            let upstreams = match full.strip_prefix(BRANCHES) {
                Some(branch) if to_upstream => {
                    self.look.settings(&format!("branch.{branch}.merge"))?
                }
                _ => Vec::new(),
            };
            mapped.push(match &upstreams[..] {
                [] => full,
                [upstream] => format!("{full}:{upstream}"),
                _ => return Ok(None),
            });
        }
        Ok(Some(mapped))
    }

    fn ref_called(&self, name: &str) -> anyhow::Result<Option<String>> {
        let full = self.look.full_name(name)?;
        Ok(full.filter(|full| {
            ["", "refs/", TAGS, BRANCHES, REMOTE_BRANCHES]
                .iter()
                .any(|before| full.strip_prefix(before) == Some(name))
        }))
    }

    fn refs_by_default(&self) -> Refs {
        let configured = self.configured()?;
        if !configured.is_empty() {
            return self.refspecs(&configured);
        }
        let default = self.look.setting("push.default")?;
        if default.as_deref() == Some("matching") {
            return self.matching(false).map(Some);
        }
        let Some(branch) = &self.branch else {
            return Ok(None);
        };
        let from = format!("{BRANCHES}{branch}");
        let to = match default.as_deref() {
            Some("nothing") => return Ok(None),
            Some(default) if PUSHES_TO_THE_UPSTREAM.contains(&default) => {
                match self.look.setting(&format!("branch.{branch}.merge"))? {
                    Some(upstream) => upstream,
                    None => return Ok(None),
                }
            }
            _ => from.clone(),
        };
        Ok(Some(vec![self.updates(from, to, false)]))
    }

    fn matching(&self, plus: bool) -> anyhow::Result<Vec<PushedRef>> {
        let mut refs = Vec::new();
        for full in self.look.refs(BRANCHES)? {
            let name = full.strip_prefix(BRANCHES).unwrap_or(&full);
            if self.is_on_the_remote(name)? {
                refs.push(self.updates(full.clone(), full, plus));
            }
        }
        Ok(refs)
    }

    fn each_of(&self, prefix: &str) -> anyhow::Result<Vec<PushedRef>> {
        let refs = self.look.refs(prefix)?.into_iter();
        Ok(refs
            .map(|full| self.updates(full.clone(), full, false))
            .collect())
    }

    fn is_on_the_remote(&self, branch: &str) -> anyhow::Result<bool> {
        let tracked = format!("{REMOTE_BRANCHES}{}/{branch}", self.remote);
        Ok(self.look.commit(&tracked)?.is_some())
    }

    fn refspecs(&self, named: &[String]) -> Refs {
        let mut refs = Vec::new();
        for refspec in named {
            let (plus, plain) = without_the_plus(refspec);
            if plain.contains('*') && !plain.starts_with('^') {
                let Some(each) = self.each_matching(plain, plus)? else {
                    return Ok(None);
                };
                refs.extend(each);
                continue;
            }
            match plain.rsplit_once(':') {
                _ if plain.is_empty() || plain.starts_with('^') => return Ok(None),
                Some(("", "")) => refs.extend(self.matching(plus)?),
                Some(("", deleted)) => refs.push(self.deletes(deleted)?),
                Some((from, to)) if !to.is_empty() => {
                    let from = self.source(from)?;
                    let to = if from.starts_with(TAGS) && !self.is_on_the_remote(to)? {
                        full_name(to, TAGS)
                    } else {
                        full_name(to, BRANCHES)
                    };
                    refs.push(self.updates(from, to, plus));
                }
                _ => {
                    let from = self.source(plain.trim_end_matches(':'))?;
                    refs.push(self.updates(from.clone(), full_name(&from, BRANCHES), plus));
                }
            }
        }
        Ok(Some(refs))
    }

    fn each_matching(&self, plain: &str, plus: bool) -> Refs {
        let (from, to) = plain.rsplit_once(':').unwrap_or((plain, plain));
        if [from, to].iter().any(|side| side.matches('*').count() != 1) {
            return Ok(None);
        }
        let every = self.look.refs("refs/")?.into_iter();
        Ok(Some(
            every
                .filter_map(|full| {
                    let to = renamed(from, to, &full)?;
                    Some(self.updates(full, to, plus))
                })
                .collect(),
        ))
    }

    fn source(&self, named: &str) -> anyhow::Result<String> {
        Ok(self
            .look
            .full_name(named)?
            .unwrap_or_else(|| named.to_owned()))
    }

    fn deletes(&self, named: &str) -> anyhow::Result<PushedRef> {
        let is_a_tag = !self.is_on_the_remote(named)?
            && self.look.commit(&format!("{TAGS}{named}"))?.is_some();
        Ok(PushedRef {
            on_the_remote: full_name(named, if is_a_tag { TAGS } else { BRANCHES }),
            change: RefChange::Deletes,
        })
    }

    fn updates(&self, from: String, to: String, plus: bool) -> PushedRef {
        let force = if plus || self.mirrors || self.words.has("force") {
            Force::Outright
        } else if self.has_a_lease_on(&to) {
            Force::WithALease
        } else {
            Force::No
        };
        PushedRef {
            on_the_remote: to,
            change: RefChange::Updates { from, force },
        }
    }

    fn has_a_lease_on(&self, full: &str) -> bool {
        let names_it = |lease: &str| {
            let named = lease.split(':').next().unwrap_or_default();
            full_name(named, BRANCHES) == full || full_name(named, TAGS) == full
        };
        self.words.has("force-with-lease")
            && (self.words.times("force-with-lease")
                > self.words.values("force-with-lease").count()
                || self.words.values("force-with-lease").any(names_it))
    }
}

fn without_the_plus(refspec: &str) -> (bool, &str) {
    match refspec.strip_prefix('+') {
        Some(plain) => (true, plain),
        None => (false, refspec),
    }
}

fn mapped_by(configured: &str, full: &str) -> Option<String> {
    let (plus, plain) = without_the_plus(configured);
    let (from, to) = plain.rsplit_once(':')?;
    let to = renamed(from, to, full)?;
    let plus = if plus { "+" } else { "" };
    Some(format!("{plus}{full}:{to}"))
}

fn renamed(from: &str, to: &str, full: &str) -> Option<String> {
    match from.split_once('*') {
        None => (from == full).then(|| to.to_owned()),
        Some((before, after)) => {
            let matched = full.strip_prefix(before)?.strip_suffix(after)?;
            Some(to.replacen('*', matched, 1))
        }
    }
}

fn full_name(named: &str, kind: &str) -> String {
    if named.starts_with("refs/") {
        named.to_owned()
    } else if named.starts_with("heads/") || named.starts_with("tags/") {
        format!("refs/{named}")
    } else {
        format!("{kind}{named}")
    }
}
