use wf::Hand;

const HEAD: &str = "HEAD";

pub struct Tip {
    pub reference: String,
    pub shown_as: String,
}

pub fn tip_of_the_default_branch(
    hand: &Hand<'_, impl Sized>,
    git: impl Fn(&[&str]) -> anyhow::Result<String>,
) -> anyhow::Result<Tip> {
    let repo = hand.default_branch()?;
    let landed = format!("refs/remotes/{}/{}", repo.remote, repo.branch);
    let found = git(&["for-each-ref", "--format=%(refname)", &landed])?;
    Ok(if found.lines().any(|name| name == landed) {
        Tip {
            reference: landed,
            shown_as: format!("{}/{}", repo.remote, repo.branch),
        }
    } else {
        Tip {
            reference: String::from(HEAD),
            shown_as: String::from("this checkout's own commits"),
        }
    })
}
