#[cfg(test)]
mod workflow;

use std::path::Path;

use anyhow::bail;
use clap::{Parser, ValueEnum};
use serde::Serialize;

use crate::files;
use crate::pack::{Target, VERSION};

#[derive(Debug, Parser)]
#[command(
    bin_name = "cargo xtask release-builds",
    about = "Refuse a tag that no release may be made from, and list the builds of its release",
    after_help = "The tag must be v and the version in the workspace's Cargo.toml, and the commit checked out must be on the default branch. Then it prints one line, builds=JSON, with each target that cargo xtask pack knows and the GitHub runner that builds it. The release workflow makes one job of each.\n\nTo release, set the version, merge that, and push the tag v and the version on the merged commit. The workflow drafts the release and a person publishes it. A tag that has a release or a draft already is refused: delete the draft to have it made again."
)]
struct Asked {
    #[arg(value_name = "TAG", help = "The tag, such as v1.2.3")]
    tag: String,
    #[arg(
        long,
        value_name = "BRANCH",
        default_value = "origin/main",
        help = "The default branch, as this checkout names it"
    )]
    on: String,
}

#[derive(Debug, Serialize)]
struct Build {
    target: &'static str,
    runner: &'static str,
}

pub fn run(root: &Path) -> anyhow::Result<()> {
    let asked = Asked::parse_from(std::env::args_os().skip(1));
    names_the_version(&asked.tag, VERSION)?;
    is_on(root, &asked.on)?;
    println!("builds={}", builds()?);
    Ok(())
}

fn names_the_version(tag: &str, version: &str) -> anyhow::Result<()> {
    if tag.strip_prefix('v') != Some(version) {
        bail!(
            "the tag is {tag} and the workspace is at {version}: tag a commit whose Cargo.toml has the version to release, with v before it, which is v{version} here"
        );
    }
    Ok(())
}

fn is_on(root: &Path, branch: &str) -> anyhow::Result<()> {
    let outside = files::read_git(
        root,
        &["rev-list", "--max-count=1", "HEAD", "--not", branch, "--"],
    )?;
    if !outside.is_empty() {
        bail!(
            "the commit checked out is not on {branch}, so its gate may never have passed: merge it first, then tag the merged commit"
        );
    }
    Ok(())
}

fn builds() -> anyhow::Result<String> {
    let builds: Vec<Build> = Target::value_variants()
        .iter()
        .map(|target| Build {
            target: target.name(),
            runner: target.runner(),
        })
        .collect();
    Ok(serde_json::to_string(&builds)?)
}

#[cfg(test)]
mod tests {
    use super::{builds, is_on, names_the_version};
    use crate::files::tests::Checkout;

    #[test]
    fn a_tag_of_another_version_is_refused_with_both_numbers() {
        let refused = names_the_version("v0.2.0", "0.1.0")
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("v0.2.0") && refused.contains("at 0.1.0"),
            "{refused}"
        );
        for tag in ["0.1.0", "v0.1", "v0.1.0-rc.1", "vv0.1.0", "v0.1.00", ""] {
            assert!(names_the_version(tag, "0.1.0").is_err(), "{tag}");
        }
        names_the_version("v0.1.0", "0.1.0").unwrap();
    }

    #[test]
    fn a_commit_is_refused_until_it_is_on_the_default_branch() {
        let checkout = Checkout::on_main(&[("a.txt", "one")]);
        is_on(checkout.root(), "main").unwrap();
        checkout.git(&["checkout", "-q", "-b", "side"]);
        checkout.put("a.txt", "two");
        checkout.commit();
        let refused = is_on(checkout.root(), "main").unwrap_err().to_string();
        assert!(refused.contains("not on main"), "{refused}");
        checkout.git(&["branch", "-f", "main", "side"]);
        checkout.git(&["checkout", "-q", "--detach", "side~1"]);
        is_on(checkout.root(), "main").unwrap();
        assert!(is_on(checkout.root(), "no-such-branch").is_err());
    }

    #[test]
    fn each_target_is_built_on_a_runner_with_its_own_processor() {
        assert_eq!(
            builds().unwrap(),
            r#"[{"target":"x86_64-unknown-linux-musl","runner":"ubuntu-24.04"},{"target":"aarch64-unknown-linux-musl","runner":"ubuntu-24.04-arm"}]"#
        );
    }
}
