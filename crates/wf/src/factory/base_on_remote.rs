use std::path::Path;

use super::Factory;
use crate::up::Starting;

impl Factory {
    pub(super) fn refuse_no_base_to_land_on(
        &self,
        starting: Starting,
        root: &Path,
    ) -> anyhow::Result<()> {
        if self.programs.kinds().next().is_none() {
            return Ok(());
        }
        let repo = self.repo(root.to_owned());
        if let Err(unfit) = repo.fork_can_be_named() {
            anyhow::bail!(crate::up::no_fork_to_push_to(starting, &repo, &unfit));
        }
        let base = lane::BaseOnRemote::of(&repo);
        if let lane::BaseOnRemote::NotTold { why } = &base {
            tracing::warn!(
                name: "remote.not_asked",
                remote = repo.remote,
                branch = repo.branch,
                why,
                "remote.not_asked"
            );
        }
        match crate::up::no_base_to_land_on(starting, &repo, &base) {
            Some(refused) => anyhow::bail!(refused),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Factory;
    use crate::up::Starting;

    #[test]
    fn only_a_factory_with_a_program_for_a_unit_needs_a_remote() {
        fn nothing(_: &mut lane::Cx<'_>, _: &tracker::Unit) -> Result<lane::Outcome, lane::Stop> {
            Ok(lane::Outcome::finished(String::new()))
        }
        let dir = tempfile::tempdir().unwrap();
        let git = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(git.success());
        let refused = |factory: Factory| {
            factory
                .refuse_no_base_to_land_on(Starting::Run, dir.path())
                .err()
                .map(|refused| refused.to_string())
        };
        assert_eq!(refused(Factory::new("f")), None);
        let works = Factory::new("f")
            .program("unit", nothing)
            .remote("upstream", "trunk");
        let said = refused(works).unwrap();
        for part in [
            "upstream/trunk",
            "remote add upstream URL",
            ".remote(REMOTE, BRANCH)",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
        let to_a_fork = Factory::new("f")
            .program("unit", nothing)
            .remote("upstream", "trunk")
            .pushes_to_fork("mine");
        let said = refused(to_a_fork).unwrap();
        for part in [
            "pushes to the fork mine",
            "the remote mine names no GitHub repository",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
    }
}
