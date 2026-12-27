mod asked_for;
#[cfg(false)]
#[path = "../program/main.rs"]
mod compiled_by_the_build_script;
mod fake_gh;
mod pull_request_answer;

use std::io::{Error, Result};
use std::path::Path;

pub use asked_for::fields_lacking;
pub use fake_gh::{FakeGh, GoesWrong, Place, fork_opens_from, state_in};
pub use pull_request_answer::{
    PULL_REQUEST_ANSWER_FILE, account, answer_with, answer_with_one_of_each, approval,
    base_requiring, changed, commits_with, open_pull_request, open_thread, page, passed_check,
    passed_status, review_asked_of, team, user,
};

const COMPILED: &str = concat!(env!("OUT_DIR"), "/gh");
const LONGEST_FIRST_LINE: usize = 255;

pub fn install(program: &Path, state: &Path, origin: &Path) -> Result<()> {
    install_naming(program, &[state, origin], None)
}

pub fn install_issue_api(program: &Path, state: &Path) -> Result<()> {
    install_naming(program, &[state], None)
}

fn install_naming(program: &Path, folders: &[&Path], login: Option<&str>) -> Result<()> {
    let mut text = first_line_naming(COMPILED)? + "\n";
    for folder in folders {
        text += &format!("{}\n", folder.display());
    }
    if let Some(login) = login {
        text += &format!("{login}\n");
    }
    os::write_program(program, text)
}

fn first_line_naming(compiled: &str) -> Result<String> {
    let line = format!("#!{compiled}");
    if line.len() > LONGEST_FIRST_LINE || compiled.contains(char::is_whitespace) {
        return Err(Error::other(format!(
            "the kernel cannot start the fake GitHub by its path {compiled}: set CARGO_TARGET_DIR to a shorter path without spaces"
        )));
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_the_kernel_cannot_take_from_a_first_line_is_refused_with_the_way_out() {
        assert_eq!(first_line_naming("/target/gh").unwrap(), "#!/target/gh");
        for compiled in [String::from("/my target/gh"), "/target".repeat(40)] {
            let refused = first_line_naming(&compiled).unwrap_err().to_string();
            assert!(refused.contains("set CARGO_TARGET_DIR"), "{refused}");
        }
    }
}
