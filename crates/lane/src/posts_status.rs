use jiff::SignedDuration;

use crate::check::RunCheck;
use crate::session::shell_join;

const NAME: &str = "post-checks-status";
const TIME_LIMIT: SignedDuration = SignedDuration::from_mins(3);

const GH_SIGNED_IN: &str = r#"launcher=$2 github_job=$3
gh() { "$launcher" "$github_job" "$@"; }"#;

pub(crate) fn check_sign_in(job: &jobs::Job) -> Result<(), crate::Error> {
    if let [_, _, _, name, _, _, flag] = job.spec.command.as_slice()
        && name == NAME
        && flag == crate::GITHUB_JOB
    {
        crate::github::check_job_sign_in(job)?;
    }
    Ok(())
}

impl RunCheck {
    pub(crate) fn job_command(&self, gh: &crate::Gh) -> Result<Vec<String>, crate::Error> {
        let mut command = self.command.clone();
        if gh.token_command.is_some()
            && let [sh, flag, script, name, _] = command.as_mut_slice()
            && sh == "sh"
            && flag == "-c"
            && name == NAME
        {
            *script = format!("{GH_SIGNED_IN}\n{script}");
            command.extend(crate::github::job_launcher()?);
        }
        Ok(command)
    }

    pub fn posts_status(repository: &str, status: &str, description: &str) -> RunCheck {
        let fields = shell_join(&[
            String::from("-f"),
            format!("context={status}"),
            String::from("-f"),
            format!("description={description}"),
        ]);
        let permission = crate::roles::OWN_PERMISSION_HERE;
        let writes = crate::roles::VIEWER_PERMISSIONS_THAT_PUSH.join("|");
        let script = format!(
            r#"set -e
role=$(gh api graphql -f '{permission}' -f "owner=${{1%%/*}}" -f "name=${{1#*/}}" --jq '.data.repository.viewerPermission')
case "$role" in
  {writes}) ;;
  *) echo "Skipping commit status for $1 without confirmed write access ($role)" >&2; exit 0 ;;
esac
head=$(git rev-parse HEAD)
git push -q origin "$head:refs/wf-checked/$head"
gh api --silent -X POST "repos/$1/statuses/$head" -f state=success {fields}"#
        );
        RunCheck {
            name: String::from(NAME),
            command: ["sh", "-c", &script, NAME, repository]
                .map(String::from)
                .into(),
            time_limit: TIME_LIMIT,
            memory_max: None,
            memory_needed: None,
            slots: Vec::new(),
            keyed: None,
            red_at_base: None,
            must_run_tests: crate::MustRunTests::OnATarget,
        }
    }
}
