use wf::first_look::WorkTree;

pub enum Shared {
    NothingIsCommitted,
    CannotTell(String),
    At(String),
}

pub fn commit_shared_with(tree: &WorkTree, repo: &lane::Repo) -> Shared {
    if commit_at(tree, "HEAD").is_none() {
        return Shared::NothingIsCommitted;
    }
    let lane::Repo { remote, branch, .. } = repo;
    let places = [
        format!("refs/remotes/{remote}/{branch}"),
        format!("refs/heads/{branch}"),
    ];
    let Some(tip) = places.iter().find_map(|place| commit_at(tree, place)) else {
        return Shared::CannotTell(format!(
            "this clone does not have the branch {branch}. Get it with git fetch {remote} {branch}:refs/remotes/{remote}/{branch}, or in a workflow check out with fetch-depth: 0"
        ));
    };
    match tree.git(&["merge-base", "HEAD", &tip], None, None) {
        Ok(shared) => Shared::At(String::from_utf8_lossy(&shared).trim().to_owned()),
        Err(_) => Shared::CannotTell(format!(
            "this clone holds no commit that HEAD and {branch} share. Get the rest with git fetch --unshallow, or in a workflow check out with fetch-depth: 0"
        )),
    }
}

fn commit_at(tree: &WorkTree, revision: &str) -> Option<String> {
    let commit = format!("{revision}^{{commit}}");
    let answer = tree.git(&["rev-parse", "--verify", "--quiet", &commit], None, None);
    Some(String::from_utf8_lossy(&answer.ok()?).trim().to_owned())
}
