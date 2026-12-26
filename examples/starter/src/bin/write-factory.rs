use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use wf::anyhow::{self, Context, bail};
use wf::clap::{self, Parser, builder::NonEmptyStringValueParser};
use wf::{Install, json};

const STARTER: &str = include_str!("../main.rs");
const STARTER_NAME: &str = "\"starter\"";
const STARTER_MANIFEST: &str = "\"examples/starter/Cargo.toml\"";
const CRATE: &str = "harness";
const MANIFEST: &str = "harness/Cargo.toml";
const IGNORED: &str = "/target\n";
const GUARDS_BESIDE_WF: &str = "../guards";
const TOGETHER_BESIDE_WF: &str = "../together";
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
    let install = Install::new(&args.name, MANIFEST, CRATE)?;
    let manifest = manifest(&dependencies(args)?);
    let source = source(&install)?;
    if !args.repo.join(".git").exists() {
        bail!(
            "{} is not the top of a git checkout, where the factory's command looks for {MANIFEST}: give the directory that holds .git, or run git init there first",
            args.repo.display()
        );
    }
    write_crate(&args.repo.join(CRATE), &manifest, &source)?;
    Ok(format!(
        "wrote {MANIFEST}, {CRATE}/src/main.rs and {CRATE}/.gitignore in {repo}\nrun next, in {repo}:\n  {} install\n  {} mcp --install\n",
        install.cargo_run(),
        install.name,
        repo = args.repo.display(),
    ))
}

struct Dependencies {
    guards: String,
    together: String,
    wf: String,
}

fn dependencies(args: &Args) -> anyhow::Result<Dependencies> {
    match (&args.wf_path, &args.git, &args.rev) {
        (Some(path), _, _) => {
            let at = |dir: &str| format!("{{ path = {} }}", quoted(dir));
            Ok(Dependencies {
                guards: at(&crate_at(&path.join(GUARDS_BESIDE_WF), "guards")?),
                together: at(&crate_at(&path.join(TOGETHER_BESIDE_WF), "together")?),
                wf: at(&crate_at(path, "wf")?),
            })
        }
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
            let fetched = format!("{{ git = {}, rev = {} }}", quoted(url), quoted(rev));
            Ok(Dependencies {
                guards: fetched.clone(),
                together: fetched.clone(),
                wf: fetched,
            })
        }
        _ => bail!("say where wf comes from: --git with --rev, or --wf-path"),
    }
}

fn crate_at(path: &Path, name: &str) -> anyhow::Result<String> {
    let line_that_names_it = format!("name = \"{name}\"");
    let is_it = std::fs::read_to_string(path.join("Cargo.toml"))
        .is_ok_and(|manifest| manifest.lines().any(|line| line == line_that_names_it));
    if !is_it {
        bail!(
            "--wf-path leads to {}, which does not hold the {name} crate: give crates/wf in a checkout of wfactory",
            path.display()
        );
    }
    let absolute = path
        .canonicalize()
        .with_context(|| format!("cannot resolve {}", path.display()))?;
    absolute.to_str().map(str::to_owned).with_context(|| {
        format!(
            "{} is not UTF-8, which a manifest must be: move the checkout",
            absolute.display()
        )
    })
}

fn quoted(text: &str) -> String {
    json!(text).to_string()
}

fn manifest(dependencies: &Dependencies) -> String {
    let Dependencies {
        guards,
        together,
        wf,
    } = dependencies;
    format!(
        "[package]\nname = \"{CRATE}\"\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n[dependencies]\nguards = {guards}\ntogether = {together}\nwf = {wf}\n\n[workspace]\n"
    )
}

fn source(install: &Install) -> anyhow::Result<String> {
    let named = replace_only(STARTER, STARTER_NAME, &install.name)?;
    replace_only(&named, STARTER_MANIFEST, &install.manifest)
}

fn replace_only(source: &str, literal: &str, value: &str) -> anyhow::Result<String> {
    let found = source.matches(literal).count();
    if found != 1 {
        bail!(
            "examples/starter/src/main.rs holds {literal} {found} times, and write-factory replaces the only one: change its constants with the starter"
        );
    }
    Ok(source.replacen(literal, &quoted(value), 1))
}

fn write_crate(dir: &Path, manifest: &str, source: &str) -> anyhow::Result<()> {
    std::fs::create_dir(dir).map_err(|error| match error.kind() {
        ErrorKind::AlreadyExists => anyhow::anyhow!(
            "{} is already there, and write-factory leaves it as it is: move it away to start over",
            dir.display()
        ),
        _ => anyhow::anyhow!("cannot make {}: {error}", dir.display()),
    })?;
    let written = std::fs::write(dir.join("Cargo.toml"), manifest)
        .and_then(|()| std::fs::write(dir.join(".gitignore"), IGNORED))
        .and_then(|()| std::fs::create_dir(dir.join("src")))
        .and_then(|()| std::fs::write(dir.join("src/main.rs"), source));
    if written.is_err() {
        let _ = std::fs::remove_dir_all(dir);
    }
    written.with_context(|| format!("cannot write the crate in {}", dir.display()))
}
