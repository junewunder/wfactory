use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::fork::repository_on;
use crate::{Error, Forge, Gh, Git, MergeMethod, Repo, SIGN_IN_ENV, ToolError};

#[derive(Clone, Copy)]
pub enum LandsBy<'a> {
    Undeclared,
    Stack { status: &'a str, kept_here: bool },
    PullRequest(MergeMethod),
}

#[derive(Deserialize)]
struct Rule {
    #[serde(rename = "type")]
    kind: String,
    ruleset_id: Option<u64>,
    parameters: Option<Parameters>,
}

fn allows(methods: &[String], method: MergeMethod) -> bool {
    methods
        .iter()
        .any(|name| name == method.flag().trim_start_matches('-'))
}

impl Rule {
    fn permits(&self, method: MergeMethod, signs_commits: bool) -> bool {
        match self.kind.as_str() {
            "pull_request" => self
                .parameters
                .as_ref()
                .and_then(|p| p.allowed_merge_methods.as_ref())
                .is_none_or(|methods| allows(methods, method)),
            "required_linear_history" => method != MergeMethod::Merge,
            "required_signatures" => match method {
                MergeMethod::Rebase => false,
                MergeMethod::Merge => signs_commits,
                MergeMethod::Squash => true,
            },
            _ => true,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Parameters {
    allowed_merge_methods: Option<Vec<String>>,
    required_approving_review_count: u32,
    require_code_owner_review: bool,
    required_review_thread_resolution: bool,
    require_last_push_approval: bool,
    required_status_checks: Vec<Check>,
    strict_required_status_checks_policy: bool,
}

#[derive(Deserialize)]
struct Check {
    context: String,
    integration_id: Option<i64>,
}

#[derive(Deserialize)]
struct Ruleset {
    current_user_can_bypass: Option<String>,
}

#[derive(Deserialize)]
struct Protection {
    required_pull_request_reviews: Option<Parameters>,
    required_linear_history: Option<Enabled>,
    required_signatures: Option<Enabled>,
    required_status_checks: Option<Checks>,
}

#[derive(Deserialize)]
struct Enabled {
    enabled: bool,
}

#[derive(Deserialize)]
struct Checks {
    contexts: Vec<String>,
}

fn segment(name: &str) -> String {
    name.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

struct Branch<'a> {
    gh: Gh,
    repo: &'a Repo,
    project: String,
    host: String,
    env: Vec<(&'a str, &'a str)>,
    signs_commits: bool,
}

impl Branch<'_> {
    fn read<T: DeserializeOwned>(&self, path: &str, flags: &[&str]) -> Result<T, Error> {
        let path = format!("repos/{}/{path}", self.project);
        let mut args = vec!["api", &path, "--hostname", &self.host];
        args.extend_from_slice(flags);
        let answer = self.gh.run_with_env(&self.repo.root, &args, &self.env)?;
        serde_json::from_str(&answer).map_err(|error| Error::GhAnswer {
            asked: format!("api {path}"),
            answer: self.gh.answer_in_an_error(&answer),
            why: error.to_string(),
        })
    }

    fn bypasses(&self, id: u64, way: LandsBy<'_>, notes: &mut Vec<String>) -> bool {
        match self.read::<Ruleset>(&format!("rulesets/{id}"), &[]) {
            Ok(set) => match set.current_user_can_bypass.as_deref() {
                Some("always" | "exempt") => true,
                Some("pull_requests_only") => matches!(way, LandsBy::PullRequest(_)),
                _ => false,
            },
            Err(why) => {
                notes.push(format!(
                    "warning: could not check bypass for ruleset {id}: {why}"
                ));
                false
            }
        }
    }

    fn check(&self, way: LandsBy<'_>) -> Result<Vec<String>, String> {
        let name = segment(&self.repo.branch);
        let here = format!("{} branch {}", self.project, self.repo.branch);
        let mut notes = Vec::new();
        let mut refused = Vec::new();
        let mut bypass = BTreeMap::new();
        let lands_elsewhere = matches!(
            way,
            LandsBy::Stack {
                kept_here: false,
                ..
            }
        );
        match self.read::<Vec<Vec<Rule>>>(
            &format!("rules/branches/{name}"),
            &["--paginate", "--slurp"],
        ) {
            Ok(pages) => {
                let mut rules = Vec::new();
                for rule in pages.into_iter().flatten() {
                    if !lands_elsewhere && let Some(id) = rule.ruleset_id {
                        let skips = bypass
                            .entry(id)
                            .or_insert_with(|| self.bypasses(id, way, &mut notes));
                        if *skips {
                            notes.push(format!(
                                "the signed-in account bypasses {:?} in ruleset {id} when landing",
                                rule.kind
                            ));
                            continue;
                        }
                    }
                    rules.push(rule);
                }
                let fit = [MergeMethod::Squash, MergeMethod::Rebase, MergeMethod::Merge]
                    .into_iter()
                    .find(|&method| {
                        rules
                            .iter()
                            .all(|rule| rule.permits(method, self.signs_commits))
                    });
                let fix = way.method_fix(fit);
                for rule in rules {
                    way.compare(rule, &fix, self.signs_commits, &mut refused, &mut notes);
                }
            }
            Err(why) => notes.push(format!(
                "warning: could not read GitHub branch rules: {why}"
            )),
        }
        match self.read::<Protection>(&format!("branches/{name}/protection"), &[]) {
            Ok(protection) => protection.describe(&mut notes),
            Err(Error::Tool(ToolError::Failed { stderr, .. }))
                if stderr == "gh: Branch not protected (HTTP 404)" => {}
            Err(why) => notes.push(format!(
                "warning: could not read classic branch protection: {why}"
            )),
        }
        if lands_elsewhere && !refused.is_empty() {
            notes.push(String::from(
                "The account on the machine that keeps the stack lander decides whether these rules apply. The following changes are only needed without a bypass.",
            ));
            notes.append(&mut refused);
        }
        if refused.is_empty() {
            Ok(notes
                .into_iter()
                .map(|note| format!("{here}: {note}"))
                .collect())
        } else {
            refused.extend(notes);
            Err(format!(
                "up started nothing: {here}: {}",
                refused.join("\n")
            ))
        }
    }
}

impl Protection {
    fn describe(self, notes: &mut Vec<String>) {
        if let Some(reviews) = self.required_pull_request_reviews {
            notes.push(String::from(
                "classic branch protection requires a pull request",
            ));
            reviews.reviews(notes);
        }
        if self
            .required_linear_history
            .is_some_and(|rule| rule.enabled)
        {
            notes.push(String::from(
                "classic branch protection requires linear history",
            ));
        }
        if self.required_signatures.is_some_and(|rule| rule.enabled) {
            notes.push(String::from(
                "classic branch protection requires signed commits",
            ));
        }
        if let Some(checks) = self.required_status_checks {
            notes.push(format!(
                "classic branch protection requires checks {:?}",
                checks.contexts
            ));
        }
    }
}

impl LandsBy<'_> {
    pub fn check(
        self,
        gh: &Gh,
        repo: &Repo,
        lanes_env: &BTreeMap<String, String>,
        signs_commits: bool,
    ) -> Result<Vec<String>, String> {
        let mut gh = gh.impatient();
        gh.project = Some(repo.remote.clone());
        let warning = |error| {
            Ok(vec![format!(
                "warning: could not check GitHub branch rules for {}/{}: {error}",
                repo.remote, repo.branch
            )])
        };
        match gh.forge_of(&repo.root) {
            Ok(Forge::Another | Forge::NoHostNamed) => return Ok(Vec::new()),
            Err(error) => return warning(error),
            Ok(Forge::ServedByGh) => {}
        }
        gh.project = None;
        let project = match repository_on(&Git::limited_to(gh.limit), &repo.root, &repo.remote) {
            Ok(project) => project,
            Err(error) => return warning(error),
        };
        let host = match gh.host_of(&repo.root, &repo.remote) {
            Ok(host) => host,
            Err(error) => return warning(error),
        };
        let env = SIGN_IN_ENV
            .into_iter()
            .map(|key| (key, lanes_env.get(key).map_or("", String::as_str)))
            .collect();
        Branch {
            gh,
            repo,
            project,
            host,
            env,
            signs_commits,
        }
        .check(self)
    }

    fn compare(
        self,
        rule: Rule,
        fix: &str,
        signs_commits: bool,
        refused: &mut Vec<String>,
        notes: &mut Vec<String>,
    ) {
        let parameters = rule.parameters.unwrap_or_default();
        match rule.kind.as_str() {
            "pull_request" => {
                match self {
                    Self::Stack { .. } => refused.push(format!(
                        "pull_request forbids the stack lander's direct push. {fix}"
                    )),
                    Self::Undeclared => notes.push(String::from(
                        "pull_request would refuse a direct push by cx.land(...). Use cx.land_by_pull_request(...)."
                    )),
                    Self::PullRequest(_) => {}
                }
                if let Some(methods) = &parameters.allowed_merge_methods {
                    self.check_methods(methods, fix, refused, notes);
                }
                parameters.reviews(notes);
            }
            "required_linear_history" => match self {
                Self::Stack { .. } | Self::PullRequest(MergeMethod::Merge) => refused.push(format!(
                    "required_linear_history forbids merge commits. {fix}"
                )),
                Self::Undeclared => notes.push(format!(
                    "required_linear_history forbids merge commits. {fix}"
                )),
                _ => {}
            },
            "required_signatures" => match self {
                Self::PullRequest(MergeMethod::Rebase) if signs_commits => refused.push(format!(
                    "required_signatures forbids the unsigned commits GitHub makes when it rebases. {} for a signed landing.", self.leave_to_owner()
                )),
                _ if signs_commits => notes.push(String::from(
                    "required_signatures needs a verified signature on every commit that lands. wf signs the ones it makes."
                )),
                Self::Undeclared => notes.push(format!(
                    "required_signatures would refuse the unsigned push by cx.land(...). {} for a signed landing.", self.leave_to_owner()
                )),
                Self::PullRequest(MergeMethod::Squash) => notes.push(String::from(
                    "required_signatures needs a verified signature on the commit GitHub lands"
                )),
                Self::PullRequest(_) | Self::Stack { .. } => refused.push(format!(
                    "required_signatures forbids the unsigned commits wf makes. {} for a signed landing.", self.leave_to_owner()
                )),
            },
            "required_status_checks" => {
                for check in parameters.required_status_checks {
                    let context = check.context;
                    match self {
                        Self::Stack { status, .. } if status != context => refused.push(format!(
                            "required_status_checks needs {context:?} but the stack lander has only {status:?}. Use RunCheck::posts_status(...) and .stack_lander(gate, {context:?}) for a single status, or cx.land_by_pull_request(...) for external checks."
                        )),
                        Self::Stack { .. } => {}
                        _ => notes.push(format!("required_status_checks needs {context:?} to pass before landing")),
                    }
                    if let Some(app) = check.integration_id.filter(|id| *id > 0) {
                        notes.push(format!("GitHub must receive {context:?} from app {app}"));
                    }
                }
                if parameters.strict_required_status_checks_policy {
                    notes.push(String::from("required_status_checks needs the branch up to date"));
                }
            }
            other => notes.push(format!("GitHub rule {other:?} is in force. wf cannot check it.")),
        }
    }

    fn leave_to_owner(self) -> String {
        let how = match self {
            Self::Stack { .. } => "Remove .stack_lander(...) and use",
            Self::PullRequest(_) => "Remove .checks_merge_method(...) and use",
            Self::Undeclared => "Use",
        };
        format!("{how} cx.land_by_pull_request(...) with Merges::Project")
    }

    fn check_methods(
        self,
        methods: &[String],
        fix: &str,
        refused: &mut Vec<String>,
        notes: &mut Vec<String>,
    ) {
        let method = match self {
            Self::Stack { .. } => MergeMethod::Merge,
            Self::PullRequest(method) => method,
            Self::Undeclared => {
                notes.push(format!("allowed_merge_methods is {methods:?}. Check PullRequest.method with .checks_merge_method(...)."));
                return;
            }
        };
        if allows(methods, method) {
            return;
        }
        refused.push(format!(
            "allowed_merge_methods {methods:?} excludes MergeMethod::{method:?}. {fix}"
        ));
    }

    fn method_fix(self, fit: Option<MergeMethod>) -> String {
        match (self, fit) {
            (Self::Stack { .. }, Some(fit)) => format!(
                "Remove .stack_lander(...) and use cx.land_by_pull_request(...) with Merges::Factory and MergeMethod::{fit:?}."
            ),
            (_, Some(fit)) => format!(
                "Use MergeMethod::{fit:?} in PullRequest.method and .checks_merge_method(MergeMethod::{fit:?})."
            ),
            (_, None) => format!(
                "No merge method fits all branch rules. {} to have the project handle landing.",
                self.leave_to_owner()
            ),
        }
    }
}

impl Parameters {
    fn reviews(&self, notes: &mut Vec<String>) {
        if self.required_approving_review_count > 0 {
            let n = self.required_approving_review_count;
            let plural = if n == 1 { "" } else { "s" };
            notes.push(format!("pull requests need {n} approving review{plural}"));
        }
        if self.require_code_owner_review {
            notes.push(String::from("pull requests need a code owner review"));
        }
        if self.required_review_thread_resolution {
            notes.push(String::from(
                "pull requests need all review threads resolved",
            ));
        }
        if self.require_last_push_approval {
            notes.push(String::from("pull requests need approval of the last push"));
        }
    }
}
