use super::Factory;

impl Factory {
    pub(super) fn checked_fork(self) -> Result<Factory, String> {
        let Some(fork) = &self.fork else {
            return Ok(self);
        };
        if fork == &*self.remote {
            return Err(format!(
                "{}: .pushes_to_fork({fork:?}) names the remote the factory lands on. Name the remote of the fork, or name the project's with .remote(REMOTE, BRANCH)",
                self.name
            ));
        }
        if self.stack_lander.is_some() {
            return Err(format!(
                "{}: a factory that pushes to the fork {fork} merges nothing into the project, so it can have no stack lander: remove one of the two",
                self.name
            ));
        }
        let project = Some(self.remote.clone());
        Ok(Factory {
            gh: self.gh.changed(|gh| lane::Gh { project, ..gh }),
            ..self
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Factory;

    fn refused(factory: Factory) -> String {
        factory.checked().err().unwrap()
    }

    #[test]
    fn a_factory_with_a_fork_names_the_project_in_its_gh_calls_and_one_without_names_none() {
        let project = |factory: Factory| {
            let factory = factory.checked().unwrap();
            factory.gh.project.clone()
        };
        assert_eq!(project(Factory::new("f")), None);
        assert_eq!(
            project(
                Factory::new("f")
                    .pushes_to_fork("mine")
                    .remote("upstream", "main")
            )
            .as_deref(),
            Some("upstream")
        );
    }

    #[test]
    fn a_fork_that_is_the_project_or_a_stack_lander_beside_a_fork_is_refused() {
        let same = refused(Factory::new("f").pushes_to_fork("origin"));
        assert!(same.contains(".remote(REMOTE, BRANCH)"), "{same}");
        let gate = lane::RunCheck {
            red_at_base: None,
            ..lane::RunCheck::posts_status("o/r", "gate", "passed")
        };
        let lands = refused(
            Factory::new("f")
                .pushes_to_fork("mine")
                .stack_lander(gate, "gate"),
        );
        assert!(lands.contains("no stack lander"), "{lands}");
    }
}
