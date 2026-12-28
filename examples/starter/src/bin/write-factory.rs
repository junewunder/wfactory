use std::path::{Path, PathBuf};
use std::process::ExitCode;

use wf::anyhow::{self, bail};
use wf::clap::{self, Parser, builder::NonEmptyStringValueParser};
use wf::{ExampleCrate, WfFrom};

const STARTER: ExampleCrate = ExampleCrate {
    name: "starter",
    source: include_str!("../main.rs"),
    dependencies: &["guards", "together", "wf"],
};
const FETCHED_ANYWHERE: [&str; 3] = ["https://", "http://", "ssh://"];

#[derive(Parser)]
#[command(
    name = "write-factory",
    about = "Write the starter factory into a repository, as harness/Cargo.toml, harness/src/main.rs and harness/.gitignore",
    after_help = "The crate and its binary are named harness, and NAME is the command that install puts in ~/.local/bin. The crate is a workspace of its own, so a Cargo workspace around it is neither changed nor used. Its build folder is ignored, and its Cargo.lock is there to commit. Nothing is built or fetched. A repository that already has a harness is left as it is."
)]
struct Args {
    #[arg(help = "The top of the repository's checkout")]
    repo: PathBuf,
    #[arg(help = "The factory's name, which is also its command's")]
    name: String,
    #[arg(
        long,
        value_name = "URL",
        requires = "rev",
        required_unless_present = "wf_path",
        conflicts_with = "wf_path",
        help = "The git URL of wfactory, which the crate takes wf, its guards and together from"
    )]
    git: Option<String>,
    #[arg(
        long,
        requires = "git",
        value_parser = NonEmptyStringValueParser::new(),
        help = "The revision of wfactory to build against"
    )]
    rev: Option<String>,
    #[arg(
        long,
        value_name = "DIR",
        help = "The wf crate on this machine, crates/wf in a checkout of wfactory with crates/guards and crates/together beside it, in place of --git and --rev: the crate then builds on this machine only"
    )]
    wf_path: Option<PathBuf>,
}

fn main() -> ExitCode {
    match write_factory(&Args::parse()) {
        Ok(next) => {
            print!("{next}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn write_factory(args: &Args) -> anyhow::Result<String> {
    let new = STARTER.as_harness(&args.name, wf_from(args)?)?;
    if !is_checkout_root(&args.repo) {
        bail!(
            "{} is not the top of a git checkout, where the factory's command looks for {}: give the directory that holds .git, or run git init there first",
            args.repo.display(),
            new.install.manifest
        );
    }
    new.write(&args.repo)?;
    let [manifest, source, ignored] = new.files().map(|file| file.display().to_string());
    Ok(format!(
        "wrote {manifest}, {source} and {ignored} in {repo}\nrun next, in {repo}:\n  {} install\n  {} mcp --install\n",
        new.install.cargo_run(),
        new.install.name,
        repo = args.repo.display(),
    ))
}

fn is_checkout_root(repo: &Path) -> bool {
    let git = repo.join(".git");
    git.is_file()
        || git.join("HEAD").symlink_metadata().is_ok()
        || git
            .read_dir()
            .is_ok_and(|mut entries| matches!(entries.next(), Some(Ok(_))))
}

fn wf_from(args: &Args) -> anyhow::Result<WfFrom<'_>> {
    match (&args.wf_path, &args.git, &args.rev) {
        (Some(path), _, _) => Ok(WfFrom::CrateHere(path)),
        (None, Some(url), Some(rev)) => {
            if !FETCHED_ANYWHERE
                .iter()
                .any(|scheme| url.starts_with(scheme))
            {
                bail!(
                    "--git {url:?} is not a URL cargo can fetch on another machine: give one that starts with {}, or name a wf crate on this machine with --wf-path",
                    FETCHED_ANYWHERE.join(", ")
                );
            }
            Ok(WfFrom::Commit { url, rev })
        }
        _ => bail!("say where wf comes from: --git with --rev, or --wf-path"),
    }
}
