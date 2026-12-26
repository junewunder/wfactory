use std::path::Path;

use anyhow::{Context, bail};
use lane::Gh;
use serde::Deserialize;

use crate::reading::{List, MOST_PAGES, OfRepository, Page, asked};
use crate::rules::files::escaped;
use crate::rules::{MergeMethod, Requires};

const RULES: &str = "query=query RulesOfTheBranch($owner:String!,$name:String!,$ref:String!,$rules:String){\
    repository(owner:$owner,name:$name){ref(qualifiedName:$ref){\
    refUpdateRule{requiredApprovingReviewCount requiredStatusCheckContexts requiresCodeOwnerReviews requiresConversationResolution requiresLinearHistory requiresSignatures} \
    rules(first:100,after:$rules){totalCount pageInfo{hasNextPage endCursor} nodes{type parameters{__typename \
    ...on PullRequestParameters{requiredApprovingReviewCount requireCodeOwnerReview requiredReviewThreadResolution allowedMergeMethods} \
    ...on MergeQueueParameters{mergeMethod} \
    ...on RequiredStatusChecksParameters{strictRequiredStatusChecksPolicy requiredStatusChecks{context}}}}}}}}";

const PROTECTION: &str = "query=query ProtectionOfTheBranch($owner:String!,$name:String!,$ref:String!){\
    repository(owner:$owner,name:$name){ref(qualifiedName:$ref){branchProtectionRule{requiresStrictStatusChecks}}}}";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProtectionRule {
    requires_strict_status_checks: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProtectedBranch {
    branch_protection_rule: Option<ProtectionRule>,
}

#[derive(Deserialize)]
struct Protecting {
    #[serde(rename = "ref")]
    branch: Option<ProtectedBranch>,
}

#[derive(Deserialize)]
struct Holding {
    #[serde(rename = "ref")]
    branch: Option<Branch>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Branch {
    ref_update_rule: Option<Protection>,
    rules: Option<Page<Rule>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Protection {
    required_approving_review_count: Option<u64>,
    required_status_check_contexts: Option<Vec<Option<String>>>,
    requires_code_owner_reviews: bool,
    requires_conversation_resolution: bool,
    requires_linear_history: bool,
    requires_signatures: bool,
}

#[derive(Deserialize)]
struct Rule {
    #[serde(rename = "type")]
    kind: String,
    parameters: Option<Parameters>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Parameters {
    required_approving_review_count: u64,
    require_code_owner_review: bool,
    required_review_thread_resolution: bool,
    allowed_merge_methods: Option<Vec<MergeMethod>>,
    merge_method: Option<MergeMethod>,
    required_status_checks: Vec<RequiredCheck>,
    strict_required_status_checks_policy: bool,
}

#[derive(Deserialize)]
struct RequiredCheck {
    context: String,
}

#[derive(Deserialize)]
struct Protected {
    protected: bool,
    protection: Enabled,
}

#[derive(Deserialize)]
struct Enabled {
    enabled: bool,
}

pub struct OfTheBranch {
    pub requires: Requires,
    pub methods: Vec<MergeMethod>,
    a_rule_wants_it_up_to_date: bool,
    protection_requires_checks: bool,
}

pub fn wants_it_up_to_date(gh: &Gh, root: &Path, base: &str) -> anyhow::Result<bool> {
    let rules = read(gh, root, base)?;
    if rules.a_rule_wants_it_up_to_date || !rules.protection_requires_checks {
        return Ok(rules.a_rule_wants_it_up_to_date);
    }
    let of = format!("ref=refs/heads/{base}");
    let answer: OfRepository<Protecting> = asked(gh, root, PROTECTION, &["-f", &of], &[])?;
    let protection = answer
        .repository
        .branch
        .and_then(|branch| branch.branch_protection_rule)
        .context("the branch is protected, and GitHub shows only its admins whether it takes nothing but up-to-date branches")?;
    Ok(protection.requires_strict_status_checks)
}

fn protected(gh: &Gh, root: &Path, base: &str) -> anyhow::Result<Protected> {
    let path = format!("repos/{{owner}}/{{repo}}/branches/{}", escaped(base));
    let answer = gh.run(root, &["api", &path])?;
    serde_json::from_str(&answer).context("GitHub does not say whether the branch is protected")
}

pub fn read(gh: &Gh, root: &Path, base: &str) -> anyhow::Result<OfTheBranch> {
    let of = format!("ref=refs/heads/{base}");
    let mut rules: List<Rule> = List::unread();
    let mut protection = None;
    for _ in 0..MOST_PAGES {
        let cursors = [rules.cursor("rules")];
        let answer: OfRepository<Holding> = asked(gh, root, RULES, &["-f", &of], &cursors)?;
        let branch = answer
            .repository
            .branch
            .context("GitHub does not show the branch")?;
        protection = branch.ref_update_rule;
        rules.takes(Some(
            branch.rules.context("GitHub does not show its rules")?,
        ));
        if !rules.is_unfinished() {
            break;
        }
    }
    if let Some(cut) = rules.cut("its rules") {
        bail!(cut);
    }
    if protection.is_none() {
        let told = protected(gh, root, base)?;
        if told.protection.enabled || (told.protected && rules.items.is_empty()) {
            bail!("the branch is protected, and GitHub does not show this account how");
        }
    }
    Ok(joined(protection, rules.items))
}

fn joined(protection: Option<Protection>, rules: Vec<Rule>) -> OfTheBranch {
    let mut requires = Requires::default();
    let mut methods = MergeMethod::ALL.to_vec();
    if let Some(protection) = protection {
        requires.approving_reviews = protection.required_approving_review_count.unwrap_or(0);
        requires.review_by_a_code_owner = protection.requires_code_owner_reviews;
        requires.threads_resolved = protection.requires_conversation_resolution;
        requires.linear_history = protection.requires_linear_history;
        requires.signed_commits = protection.requires_signatures;
        let contexts = protection.required_status_check_contexts;
        requires
            .checks
            .extend(contexts.into_iter().flatten().flatten());
    }
    let protection_requires_checks = !requires.checks.is_empty();
    let mut a_rule_wants_it_up_to_date = false;
    for rule in rules {
        match rule.kind.as_str() {
            "REQUIRED_LINEAR_HISTORY" => requires.linear_history = true,
            "REQUIRED_SIGNATURES" => requires.signed_commits = true,
            "MERGE_QUEUE" => requires.merge_queue = true,
            _ => {}
        }
        let asks = rule.parameters.unwrap_or_default();
        requires.approving_reviews = requires
            .approving_reviews
            .max(asks.required_approving_review_count);
        requires.review_by_a_code_owner |= asks.require_code_owner_review;
        requires.threads_resolved |= asks.required_review_thread_resolution;
        a_rule_wants_it_up_to_date |=
            asks.strict_required_status_checks_policy && !asks.required_status_checks.is_empty();
        let contexts = asks.required_status_checks.into_iter();
        requires.checks.extend(contexts.map(|check| check.context));
        if let Some(allowed) = asks.allowed_merge_methods {
            methods.retain(|method| allowed.contains(method));
        }
        if let Some(only) = asks.merge_method {
            methods.retain(|method| *method == only);
        }
    }
    if requires.linear_history {
        methods.retain(|method| *method != MergeMethod::Merge);
    }
    requires.checks.sort();
    requires.checks.dedup();
    OfTheBranch {
        requires,
        methods,
        a_rule_wants_it_up_to_date,
        protection_requires_checks,
    }
}
