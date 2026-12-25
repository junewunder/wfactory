use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::Context;
use serde::Deserialize;
use store::OpenRunsBuild;

use super::Factory;
use super::stand_in::StandsIn;
use crate::cli::FactoryCli;
use crate::commands::DATABASE_FILE;

pub(crate) const ANSWERS_ITSELF_ENV: &str = "WF_ANSWERS_ITSELF";

const LOOK_LIMIT: Duration = Duration::from_secs(5);
const METADATA_LIMIT: Duration = Duration::from_secs(20);

struct RunsCopy {
    path: PathBuf,
    of: OpenRunsBuild,
}

impl RunsCopy {
    fn says(&self, factory: &str, other: &str, its_schema: i64) -> String {
        format!(
            "{factory}: run {} is open and its state is at store version {}, which {other} cannot open, being at {its_schema}, so the run's own build answers: {}",
            self.of.run,
            self.of.store_schema,
            self.path.display()
        )
    }
}

impl Factory {
    pub(super) fn hands_over_to_the_open_runs_build(
        &self,
        cli: &FactoryCli,
        typed: &[OsString],
    ) -> anyhow::Result<()> {
        if !cli.command.may_run_from_the_open_runs_build()
            || std::env::var_os(ANSWERS_ITSELF_ENV).is_some()
        {
            return Ok(());
        }
        let given = cli.global.state_dir.clone();
        let copy = crate::status::within(LOOK_LIMIT, move || {
            let state_dir = crate::logging::state_dir(given.as_deref()).ok()?;
            copy_in_place_of_this_build(&state_dir)
        })
        .flatten();
        let Some(copy) = copy else {
            return Ok(());
        };
        crate::output::step(&copy.says(&self.name, "this build", store::SCHEMA_VERSION));
        let failed = Command::new(&copy.path)
            .args(typed.get(1..).unwrap_or_default())
            .exec();
        Err(failed).with_context(|| format!("cannot start {}", copy.path.display()))
    }

    pub(super) fn answers_for_its_run(
        &self,
        checkout: &Path,
        words: &[String],
    ) -> anyhow::Result<StandsIn> {
        let said = lane::shell_join(words);
        let cli = self.wfs_own_command_in(words)?;
        anyhow::ensure!(
            cli.command.may_run_from_the_open_runs_build(),
            "{said} runs from the checkout's build"
        );
        let state_dir = crate::logging::state_dir(cli.global.state_dir.as_deref())?;
        let copy = copy_of_the_open_run(&state_dir)?.context("no run is open there")?;
        anyhow::ensure!(
            is_this_program(&copy.path),
            "the open run is on another build, {}",
            copy.path.display()
        );
        let (manifest, _) = self
            .built_from
            .as_ref()
            .context("the factory does not say how it is built")?;
        let checkouts = schema_of_the_code_under(&checkout.join(manifest))?;
        anyhow::ensure!(
            checkouts != copy.of.store_schema,
            "the checkout's build opens the state itself"
        );
        let other = format!("a build of {}", checkout.display());
        Ok(StandsIn {
            says: copy.says(&self.name, &other, checkouts),
        })
    }
}

fn is_this_program(path: &Path) -> bool {
    let whole = |path: &Path| path.canonicalize().ok();
    os::executable().is_ok_and(|exe| whole(&exe).is_some_and(|exe| Some(exe) == whole(path)))
}

fn copy_of_the_open_run(state_dir: &Path) -> anyhow::Result<Option<RunsCopy>> {
    let database = state_dir.join(DATABASE_FILE);
    if !database.try_exists()? {
        return Ok(None);
    }
    let Some(of) = store::open_runs_build(&database)? else {
        return Ok(None);
    };
    Ok(Some(RunsCopy {
        path: crate::run_image::kept(state_dir, &of.build)?,
        of,
    }))
}

fn copy_in_place_of_this_build(state_dir: &Path) -> Option<RunsCopy> {
    let copy = copy_of_the_open_run(state_dir).ok().flatten()?;
    let opens_it_better = copy.of.opens_the_store
        && copy.of.store_schema != store::SCHEMA_VERSION
        && !is_this_program(&copy.path)
        && os::Build::running().is_ok_and(|running| running != copy.of.build);
    opens_it_better.then_some(copy)
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
}

fn schema_of_the_code_under(manifest: &Path) -> anyhow::Result<i64> {
    let words = [
        "metadata",
        "--format-version",
        "1",
        "--filter-platform",
        "host-tuple",
        "--manifest-path",
    ]
    .into_iter()
    .map(OsString::from)
    .chain([manifest.into()])
    .collect::<Vec<_>>();
    let ran = os::run(Path::new("cargo"), &words, METADATA_LIMIT)
        .map_err(|error| anyhow::anyhow!(error.why()))?;
    anyhow::ensure!(ran.succeeded(), "cargo metadata failed: {}", ran.stderr);
    let metadata: Metadata = serde_json::from_str(&ran.stdout)?;
    metadata
        .packages
        .iter()
        .filter(|package| package.name == "store")
        .filter_map(|package| {
            let source = package
                .manifest_path
                .with_file_name("src")
                .join("schema.rs");
            store::schema_version_in(&std::fs::read_to_string(source).ok()?)
        })
        .next()
        .context("the checkout's code does not say which store version it is at")
}
