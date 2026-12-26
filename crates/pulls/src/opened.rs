use std::path::Path;
use std::sync::LazyLock;

use anyhow::{Context, bail};
use regex::Regex;
use serde::{Deserialize, Serialize};
use wf::{Checkout, VerifiedHere};

use crate::body::{
    CHECKED_ENDS, CHECKED_STARTS, Merged, Part, holds_a_mark, merged, outside_the_checked_part,
    with_the_checks_renewed,
};
use crate::branch::{CommitHere, PushedHead, commit_here, not_committed};
use crate::change::moved_on::written_for;
use crate::headings::{
    before_the_first_heading, headings, is_named, prose, swallows_what_follows, without_comments,
    without_the_comments_of,
};
use crate::machine_paths::MachinePaths;
use crate::reading::{Described, described};
use crate::rules::files::{Template, text_of};
use crate::rules::{Known, Rules, SHORT_COMMIT};
use crate::text::one_line;

const PLAIN_SECTIONS: [&str; 3] = ["What changed", "Why", "How to try it"];
const CHECKED_HEADING: &str = "## What was checked";
const FILES_NAMED: usize = 5;
pub const ONLY_CHECKS_RENEWED: &str =
    "Only that part was renewed, and the rest of the description and the title are as they were.";
const TO_TICK: &str = "- [ ]";

static CLOSES: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?):?\s+(?:([\w.-]+/[\w.-]+)?#|(?:https?://)?github\.com/([\w.-]+/[\w.-]+)/issues/)(\d+)\b",
    )
    .ok()
});

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    pub heading: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    pub title: Option<String>,
    pub sections: Vec<Section>,
    pub base: Option<String>,
    pub template: Option<String>,
    pub closes: Option<u64>,
    pub ready: bool,
}

impl Draft {
    fn has_no_texts(&self) -> bool {
        self.title.is_none() && self.sections.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Opened {
    pub number: u64,
    pub url: String,
    pub created: bool,
    pub only_checks_renewed: bool,
    pub commit: String,
    pub pushed_to: String,
    pub branch: String,
    pub base: String,
    pub is_draft: bool,
    pub closes: Vec<String>,
    pub verified: String,
    pub notes: Vec<String>,
}

impl Opened {
    pub fn human(&self) -> String {
        let done = if self.created { "Opened" } else { "Updated" };
        let commit = self.commit.get(..SHORT_COMMIT).unwrap_or(&self.commit);
        let mut said = vec![
            format!("{done} pull request {}: {}", self.number, self.url),
            format!(
                "Pushed commit {commit} to the branch {} of {}, to merge into {}.",
                self.branch, self.pushed_to, self.base
            ),
            format!("wf's part of the description says: {}", self.verified),
        ];
        if self.only_checks_renewed {
            said.push(String::from(ONLY_CHECKS_RENEWED));
        }
        if !self.closes.is_empty() {
            said.push(format!("Its text closes {}.", self.closes.join(", ")));
        }
        said.extend(self.notes.iter().map(|note| format!("Note: {note}.")));
        if self.is_draft {
            said.push(String::from(
                "It is a draft and stays one. Ask the person whether to mark it ready for review, and only after a yes call open again with ready.",
            ));
        }
        said.join("\n")
    }
}

pub struct BaseTip<'a> {
    pub root: &'a Path,
    pub branch: &'a str,
    pub commit: &'a str,
}

pub struct Form {
    opening: String,
    parts: Vec<Part>,
    source: String,
    pub notes: Vec<String>,
}

impl Form {
    pub fn described(
        &mut self,
        existing: &str,
        verified: &VerifiedHere,
        here: &CommitHere,
        base: &BaseTip<'_>,
    ) -> anyhow::Result<Merged> {
        let starts_from = match existing.trim() {
            "" => self.opens_a_new_description(),
            _ => existing.to_owned(),
        };
        let notes = &mut self.notes;
        let written_now = || {
            written_for(base.root, base.commit, &here.commit)
                .map_err(|error| {
                    notes.push(format!(
                        "show will not tell when the change moves on from this description, since where the branch left {} could not be told ({})",
                        base.branch,
                        one_line(&format!("{error:#}"))
                    ));
                })
                .ok()
        };
        let block = checked_block(verified, &here.commit);
        merged(&starts_from, &self.parts, &block, written_now)
    }

    fn opens_a_new_description(&mut self) -> String {
        if self.opening.is_empty() {
            return String::new();
        }
        if holds_a_mark(&self.opening) || swallows_what_follows(&self.opening) {
            self.notes.push(format!(
                "the template's text before its first heading is not in the description, since it leaves a block open or holds a marker of wf's, which would hide what follows it: {}",
                one_line(&self.opening)
            ));
            return String::new();
        }
        std::mem::take(&mut self.opening)
    }
}

fn plain_form() -> Form {
    let part = |heading: &str| Part {
        line: format!("## {heading}"),
        heading: heading.to_owned(),
        own: String::new(),
        text: None,
    };
    Form {
        opening: String::new(),
        parts: PLAIN_SECTIONS.into_iter().map(part).collect(),
        source: String::from("this repository has no template, so its description has three"),
        notes: Vec::new(),
    }
}

struct Wanted {
    part: Part,
    only_holds_others: bool,
    hint: String,
}

fn wanted_by(template: &str) -> Vec<Wanted> {
    let found = headings(template);
    found
        .iter()
        .enumerate()
        .map(|(at, heading)| {
            let next = found.get(at + 1);
            let ends = next.map_or(template.len(), |next| next.at.start);
            let under = &template[heading.at.end..ends];
            let line = without_comments(&template[heading.at.clone()]);
            Wanted {
                part: Part {
                    line: line.trim().to_owned(),
                    heading: heading.says.clone(),
                    own: without_comments(under).trim().to_owned(),
                    text: None,
                },
                only_holds_others: under.trim().is_empty()
                    && next.is_some_and(|next| next.level > heading.level),
                hint: one_line(under),
            }
        })
        .collect()
}

fn chosen<'t>(
    templates: &'t [Template],
    named: Option<&str>,
) -> anyhow::Result<Option<&'t Template>> {
    let paths = || {
        let paths: Vec<String> = templates.iter().map(|one| one_line(&one.path)).collect();
        paths.join(", ")
    };
    match (templates, named) {
        ([], None) => Ok(None),
        ([], Some(named)) => {
            bail!("this repository has no description template, so none is {named}")
        }
        ([only], None) => Ok(Some(only)),
        (several, None) => bail!(
            "this repository has {} description templates: give template, one of {}",
            several.len(),
            paths()
        ),
        (several, Some(named)) => several
            .iter()
            .find(|one| one.path == named)
            .map(Some)
            .with_context(|| {
                format!(
                    "no description template is {named}: give one of {}",
                    paths()
                )
            }),
    }
}

pub fn form(
    templates: &Known<Vec<Template>>,
    text_of: impl FnOnce(&Template) -> anyhow::Result<String>,
    draft: &Draft,
) -> anyhow::Result<Form> {
    let templates = match templates {
        Known::Read(templates) => templates,
        Known::NotRead(why) => {
            bail!(
                "whether this repository has a description template could not be read ({why}): try again"
            )
        }
    };
    let Some(template) = chosen(templates, draft.template.as_deref())? else {
        return filled(plain_form(), draft, &[], "");
    };
    let text = text_of(template)?;
    let text = text.replace("\r\n", "\n");
    let path = one_line(&template.path);
    let wanted = wanted_by(&text);
    if wanted.is_empty() {
        let mut form = plain_form();
        form.source =
            format!("the template {path} has no heading, so the description has three plain");
        form.notes.push(format!(
            "the template {path} has no heading, so the description has three plain sections and none of the template's text"
        ));
        return filled(form, draft, &[], &text);
    }
    let opening = without_comments(before_the_first_heading(&text));
    let form = Form {
        opening: opening.trim().to_owned(),
        parts: wanted.iter().map(|one| one.part.clone()).collect(),
        source: format!("the template {path} has"),
        notes: Vec::new(),
    };
    filled(form, draft, &wanted, &text)
}

fn filled(
    mut form: Form,
    draft: &Draft,
    wanted: &[Wanted],
    template: &str,
) -> anyhow::Result<Form> {
    let mut left: Vec<&Section> = draft.sections.iter().collect();
    let mut missing = Vec::new();
    for (at, part) in form.parts.iter_mut().enumerate() {
        let given = left
            .iter()
            .position(|section| is_named(&part.heading, &section.heading))
            .map(|at| without_the_comments_of(&left.remove(at).text, template).into_owned())
            .filter(|text| !without_comments(text).trim().is_empty());
        let of_template = wanted.get(at);
        if let Some(text) = given {
            if part.own.contains(TO_TICK) && !text.contains("- [") {
                form.notes.push(format!(
                    "the template has boxes to tick under \"{}\", and your text for it has none",
                    one_line(&part.heading)
                ));
            }
            refuse_what_wf_alone_may_write(
                &format!("the text for \"{}\"", one_line(&part.heading)),
                &text,
            )?;
            part.text = Some(text.trim().to_owned());
        } else if !of_template.is_some_and(|one| one.only_holds_others) {
            let hint = of_template.map_or("", |one| &one.hint);
            missing.push(match hint {
                "" => format!("\"{}\"", one_line(&part.heading)),
                hint => format!(
                    "\"{}\" (the template says there: {hint})",
                    one_line(&part.heading)
                ),
            });
        }
    }
    let headings: Vec<String> = form
        .parts
        .iter()
        .map(|part| format!("\"{}\"", one_line(&part.heading)))
        .collect();
    let headings = headings.join(", ");
    if let Some(unknown) = left.first() {
        bail!(
            "no section is called \"{}\": {} the sections {headings}",
            one_line(&unknown.heading),
            form.source
        );
    }
    if !missing.is_empty() {
        bail!(
            "each section needs a text, and none was given for {}: {} the sections {headings}",
            missing.join(", "),
            form.source
        );
    }
    Ok(form)
}

pub fn refuse_what_wf_alone_may_write(place: &str, text: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !holds_a_mark(text),
        "{place} holds a marker of wf's, <!-- wf:…, and only wf writes those: take it out"
    );
    anyhow::ensure!(
        !swallows_what_follows(text),
        "{place} leaves a comment, a code block or another block open, which would hide what follows it: close it"
    );
    Ok(())
}

pub fn refuse_what_may_not_be_sent(checkout: &Checkout<'_>, draft: &Draft) -> anyhow::Result<()> {
    if draft.has_no_texts() {
        anyhow::ensure!(
            draft.template.is_none() && draft.closes.is_none(),
            "a call without a title and sections renews only the part on what was checked, so template and closes do nothing in it: give the title and sections too, or leave them out"
        );
        return Ok(());
    }
    let given = draft.title.as_deref().unwrap_or_default();
    let title = given.trim();
    anyhow::ensure!(
        !title.is_empty(),
        "the title is empty: say in it what changed"
    );
    anyhow::ensure!(
        !title.contains(['\n', '\r']),
        "the title has more than one line"
    );
    let paths = MachinePaths::of(checkout);
    let title = ("the title".to_owned(), given);
    let sections = draft.sections.iter().map(|section| {
        let place = format!("the text for \"{}\"", one_line(&section.heading));
        (place, section.text.as_str())
    });
    for (place, text) in std::iter::once(title).chain(sections) {
        if let Some((line, path)) = paths.first_in(text) {
            bail!(
                "line {line} of {place} names a path of this machine, {path}: write it from the top of the repository, or with ~ for the home folder"
            );
        }
        refuse_what_wf_alone_may_write(&place, text)?;
    }
    Ok(())
}

pub fn verified_on(checkout: &Checkout<'_>, here: &CommitHere) -> anyhow::Result<VerifiedHere> {
    let verified = checkout.record.verified().map_err(anyhow::Error::msg)?;
    if verified.tree == here.tree {
        return Ok(verified);
    }
    let files = not_committed(checkout.root)?;
    let named: Vec<&str> = files.iter().take(FILES_NAMED).map(String::as_str).collect();
    let more = match files.len() - named.len() {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    bail!(
        "the files here are not those of the last commit, so what was checked on them says nothing of the commit a pull request shows. Commit these, or have git ignore them: {}{more}",
        named.join(", ")
    )
}

fn checked_block(verified: &VerifiedHere, commit: &str) -> String {
    format!(
        "{CHECKED_HEADING}\n\nAt commit {commit}:\n\n{}",
        verified.for_a_pull_request
    )
}

pub fn closed_by(body: &str, repository: &str) -> Vec<String> {
    let said = prose(&outside_the_checked_part(body));
    let mut closed: Vec<String> = Vec::new();
    for found in CLOSES.iter().flat_map(|closes| closes.captures_iter(&said)) {
        let named = found.get(1).or(found.get(2)).map(|named| named.as_str());
        let elsewhere = named.filter(|named| !named.eq_ignore_ascii_case(repository));
        let issue = format!("{}#{}", elsewhere.unwrap_or_default(), &found[3]);
        if !closed.contains(&issue) {
            closed.push(issue);
        }
    }
    closed
}

fn number_in(url: &str) -> Option<u64> {
    url.rsplit_once("/pull/")?.1.trim_matches('/').parse().ok()
}

fn is_the_base(head: &PushedHead, rules: &Rules) -> bool {
    head.repository.eq_ignore_ascii_case(&rules.repository)
        && (head.branch == rules.base || rules.default_branch.as_ref() == Some(&head.branch))
}

struct ToWrite {
    title: Option<String>,
    body: String,
    here: CommitHere,
    verified: VerifiedHere,
    notes: Vec<String>,
}

fn with_new_texts(
    checkout: &Checkout<'_>,
    draft: &Draft,
    title: &str,
    rules: &Rules,
    existing: &str,
) -> anyhow::Result<ToWrite> {
    let text_of =
        |template: &Template| text_of(checkout.gh, checkout.root, template, &rules.repository);
    let mut form = form(&rules.templates, text_of, draft)?;
    let here = commit_here(checkout.root)?;
    let verified = verified_on(checkout, &here)?;
    let base = BaseTip {
        root: checkout.root,
        branch: &rules.base,
        commit: &rules.commit,
    };
    let mut merged = form.described(existing, &verified, &here, &base)?;
    let mut notes = form.notes;
    if let Some(issue) = draft.closes {
        let named = format!("#{issue}");
        merged.close_with(&format!("Closes {named}"), |body| {
            closed_by(body, &rules.repository).contains(&named)
        })?;
    }
    match &rules.titles {
        Known::Read(titles) => notes.extend(titles.misfit(title)),
        Known::NotRead(why) => notes.push(format!(
            "the form of this repository's titles could not be read ({why})"
        )),
    }
    notes.extend(left_as_they_were(&merged));
    Ok(ToWrite {
        title: Some(title.to_owned()),
        body: merged.body,
        here,
        verified,
        notes,
    })
}

pub fn left_as_they_were(merged: &Merged) -> impl Iterator<Item = String> {
    merged.left_as_they_were.iter().map(|heading| {
        format!(
            "the text under \"{}\" was left as it is, since someone else wrote or changed it, and yours is not in the description. So the description does not count as written for this commit: if the text there is right, call open again and give that same text for this section",
            one_line(heading)
        )
    })
}

pub fn with_its_checks_renewed(
    existing: &str,
    verified: &VerifiedHere,
    here: &CommitHere,
    whose: &str,
) -> anyhow::Result<String> {
    let block = checked_block(verified, &here.commit);
    with_the_checks_renewed(existing, &block)?.with_context(|| {
        format!(
            "nothing was written or pushed: the description of {whose} has no {CHECKED_STARTS} and {CHECKED_ENDS}, the markers around the part on what was checked, so someone took them out or wf never wrote it. To have wf write that part again, give a title and sections"
        )
    })
}

fn with_the_checks_alone(
    checkout: &Checkout<'_>,
    open: Option<&Described>,
) -> anyhow::Result<ToWrite> {
    let open = open.context(
        "no pull request is open from this branch, so there is no description to renew: to open one, give a title and sections",
    )?;
    let here = commit_here(checkout.root)?;
    let verified = verified_on(checkout, &here)?;
    let whose = format!("pull request {}", open.number);
    let body = with_its_checks_renewed(&open.body, &verified, &here, &whose)?;
    Ok(ToWrite {
        title: None,
        body,
        here,
        verified,
        notes: Vec::new(),
    })
}

fn not_closed_by_github(rules: &Rules, closes: &[String]) -> Option<String> {
    let default = rules.default_branch.as_ref()?;
    (*default != rules.base && !closes.is_empty()).then(|| {
        format!(
            "GitHub will not close {} when this merges, since {} is not the default branch, {default}: close it by hand then",
            closes.join(", "),
            rules.base
        )
    })
}

pub fn open(checkout: &Checkout<'_>, draft: &Draft) -> anyhow::Result<Opened> {
    refuse_what_may_not_be_sent(checkout, draft)?;
    let (gh, root) = (checkout.gh, checkout.root);
    let head = PushedHead::of_the_branch(checkout)?;
    let already: Option<Described> = head
        .open
        .map(|number| described(&gh.asking_about(crate::NAME, [number]), root, number))
        .transpose()?;
    let base = draft
        .base
        .as_deref()
        .or(already.as_ref().map(|open| open.base_ref_name.as_str()));
    let rules = crate::rules::read(gh, root, base)?;
    if is_the_base(&head, &rules) {
        bail!(
            "git pushes this branch to {} of {}, which others build on, so no pull request can come from it: make a branch of its own with git switch -c NAME, or set push.default to current",
            head.branch,
            head.repository
        );
    }
    let ToWrite {
        title,
        body,
        here,
        verified,
        mut notes,
    } = match draft.title.as_deref().map(str::trim) {
        None => with_the_checks_alone(checkout, already.as_ref())?,
        Some(title) => {
            let existing = already.as_ref().map_or("", |open| open.body.as_str());
            with_new_texts(checkout, draft, title, &rules, existing)?
        }
    };
    let was_draft = already.as_ref().is_some_and(|open| open.is_draft);
    let body = match was_draft && !draft.ready {
        true => body,
        false => lane::without_the_claim(&body),
    };
    let closes = closed_by(&body, &rules.repository);
    notes.extend(not_closed_by_github(&rules, &closes));
    head.push(root, &here.commit)?;
    let (number, url) = match &already {
        Some(open) => {
            let number = open.number.to_string();
            let mut args = vec!["pr", "edit", &number, "--body", &body];
            if let Some(title) = &title {
                args.extend(["--title", title]);
            }
            if rules.base != open.base_ref_name {
                args.extend(["--base", &rules.base]);
            }
            gh.asking_about(crate::NAME, [open.number])
                .run(root, &args)
                .context("the branch was pushed, but the pull request itself was not updated")?;
            if title.as_ref().is_some_and(|title| *title != open.title) {
                notes.push(String::from("it had another title before"));
            }
            (open.number, open.url.clone())
        }
        None => {
            let from = head.named_for(&rules.repository);
            let args = [
                "pr",
                "create",
                "--head",
                &from,
                "--base",
                &rules.base,
                "--title",
                title.as_deref().unwrap_or_default(),
                "--body",
                &body,
            ];
            let said = gh
                .run(root, &args)
                .context("the branch was pushed, but no pull request was opened")?;
            let url = said.lines().last().unwrap_or_default().trim();
            let number = number_in(url).with_context(|| {
                format!(
                    "gh pr create gave no address of a pull request, but: {}",
                    one_line(&said)
                )
            })?;
            (number, url.to_owned())
        }
    };
    if was_draft && draft.ready {
        gh.asking_about(crate::NAME, [number])
            .run(root, &["pr", "ready", &number.to_string()])
            .context("the description was written, but the draft was not marked ready")?;
    }
    Ok(Opened {
        number,
        url,
        created: already.is_none(),
        only_checks_renewed: title.is_none(),
        commit: here.commit,
        pushed_to: head.repository,
        branch: head.branch,
        base: rules.base,
        is_draft: was_draft && !draft.ready,
        closes,
        verified: verified.headline,
        notes,
    })
}
