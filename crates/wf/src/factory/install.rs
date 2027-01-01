use std::path::Path;
use std::process::ExitCode;

use anyhow::Context;

use super::{Built, Factory};
use crate::commands::{DATABASE_FILE, open_store};
use crate::install::{App, BeforeInstall};
use crate::mcp::HooksWrittenBy;
use crate::output::Output;
use crate::removal::OfTheFactory;

impl Factory {
    pub(super) fn install(&self) -> anyhow::Result<crate::install::Install> {
        let (manifest, bin) = match &self.built {
            Built::From { manifest, bin } => (manifest, bin),
            Built::NotHere => anyhow::bail!(
                "this harness is the repository's {}, run by a wf that was not built here, so there is no crate to install, start or update it from: that needs a factory in a Rust crate, and `wf write-crate NAME` writes one that keeps the file",
                harness_file::FILE
            ),
            Built::OnThePath { program } => anyhow::bail!(
                "this harness is the program {program} on the PATH, so no repository it serves has a crate to build, update or install it from: do that where {program} is made"
            ),
            Built::NotSaid => anyhow::bail!(
                "the factory does not say how it is built: add .built_from(manifest, env!(\"CARGO_BIN_NAME\")) with its Cargo.toml relative to the repo's top, such as .built_from(\"harness/Cargo.toml\", env!(\"CARGO_BIN_NAME\")), or .installed_as(program) if it is a program on the PATH that serves other repositories"
            ),
        };
        Ok(self.with_its_variables(crate::install::Install::new(&self.name, manifest, bin)?))
    }

    pub(super) fn entries(&self) -> anyhow::Result<crate::install::Install> {
        match &self.built {
            Built::OnThePath { program } => {
                Ok(self.with_its_variables(crate::install::Install::on_the_path(program)?))
            }
            Built::From { .. } | Built::NotHere | Built::NotSaid => self.install(),
        }
    }

    pub fn set_up(&self, top: &Path) -> anyhow::Result<crate::install::McpInstalled> {
        self.entries()?.write_entries(top, &[])
    }

    fn with_its_variables(&self, mut install: crate::install::Install) -> crate::install::Install {
        install.remote.clone_from(&self.remote);
        install.code_also_on.clone_from(&self.code_also_on);
        install.job_variables = self
            .job_variables
            .iter()
            .flat_map(crate::JobVariables::names)
            .cloned()
            .collect();
        install.personal_variables = self
            .personal
            .iter()
            .map(|setting| setting.variable.clone())
            .collect();
        install.beside_this_persons_own_settings()
    }

    pub(super) fn hooks_written_by(&self) -> HooksWrittenBy {
        match self.entries() {
            Ok(install) => HooksWrittenBy::Install(Box::new(install)),
            Err(_) if self.is_plain_wf() => HooksWrittenBy::APerson,
            Err(_) => HooksWrittenBy::NotSaid,
        }
    }

    pub(super) fn knows_for_its_removal(&self) -> OfTheFactory {
        OfTheFactory {
            install: self.entries().ok(),
            has_guides: self.gives_guides_already(),
        }
    }

    pub(super) fn mcp_json_drift(
        &self,
        top: Option<&Path>,
    ) -> Option<crate::install::McpJsonDrift> {
        self.entries().ok()?.mcp_json_drift(top?)
    }

    pub(super) fn codex_drift(&self, top: Option<&Path>) -> Option<crate::install::CodexDrift> {
        self.entries().ok()?.codex_drift(top?)
    }

    pub(super) fn write_mcp_json(
        &self,
        apps: &[App],
        state_dir: &Path,
        now: jiff::Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        let top = crate::logging::git_toplevel()
                        .context("mcp --install writes the .mcp.json of the checkout it runs in, and this directory is not in one")?;
        let install = self.entries()?;
        self.owner_text(&top, state_dir, &install.own_command(), true, None)
            .refuse_if_cut()?;
        let mut installed =
            install.write_entries_and_keep(&top, apps, Some(&BeforeInstall::kept_in(state_dir)))?;
        if !state_dir.join(DATABASE_FILE).try_exists()? {
            open_store(state_dir, now)?;
        }
        installed.checked_line = self.says_where_the_checked_line_shows();
        out.show(&installed)?;
        Ok(ExitCode::SUCCESS)
    }

    pub(super) fn install_on_path(&self, out: Output) -> anyhow::Result<ExitCode> {
        let home = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .filter(|home| home.is_absolute())
            .context("install writes ~/.local/bin, and HOME is not set")?;
        let path_var = std::env::var("PATH").ok();
        out.show(
            &self
                .install()?
                .install_shim(&home.join(crate::install::SHIM_DIR), path_var.as_deref())?,
        )?;
        Ok(ExitCode::SUCCESS)
    }
}

#[cfg(test)]
mod tests {
    use super::Factory;

    #[test]
    fn a_factory_that_does_not_say_how_it_is_built_is_told_to_add_built_from() {
        let refused = Factory::new("x").install().unwrap_err().to_string();
        assert!(refused.contains("add .built_from(manifest"), "{refused}");
        let install = Factory::new("x")
            .built_from("f/Cargo.toml", "x-factory")
            .install()
            .unwrap();
        assert_eq!(install.bin, "x-factory");
        assert_eq!(install.remote, "origin");
        assert!(Factory::new("x").mcp_json_drift(None).is_none());
    }

    #[test]
    fn a_factory_that_builds_itself_has_to_say_how_it_is_built() {
        let builds_itself = Factory::new("x").keeps_its_build_current(crate::KeepsCurrent {
            memory_needed: 1 << 30,
            time_limit: jiff::SignedDuration::from_mins(20),
        });
        let refused = builds_itself.checked_own_build().unwrap_err();
        assert!(refused.contains("add .built_from(manifest"), "{refused}");
        let says_how = builds_itself.built_from("f/Cargo.toml", "x-factory");
        assert_eq!(says_how.checked_own_build(), Ok(()));
    }

    #[test]
    fn a_factorys_scripts_know_which_remote_is_the_projects_and_no_sign_in_to_it() {
        let line_for = |remote: &str| {
            let install = Factory::new("x")
                .remote(remote, "main")
                .built_from("f/Cargo.toml", "x-factory")
                .install()
                .unwrap();
            for script in [install.shim(), install.launcher()] {
                assert!(!script.contains("a-secret"), "{script}");
            }
            let shim = install.shim();
            let line = shim.lines().find(|line| line.starts_with("project="));
            line.unwrap().to_owned()
        };
        assert_eq!(line_for("upstream"), "project=upstream");
        assert!(
            line_for("https://me:a-secret@example.com/x.git").contains("https://example.com/x.git")
        );
    }
}
