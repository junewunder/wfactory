use std::path::Path;

use wf::JobTarget;

use crate::checkout::{Checkout, asked};

const READS_ARGUMENTS_FROM_A_FILE: char = '@';

pub fn pytest(job: &str) -> JobTarget {
    JobTarget {
        job: job.to_owned(),
        description: String::from(
            "one pytest file by its path from the top of the checkout, as tests/test_NAME.py, or one test in it, as tests/test_NAME.py::test_NAME or tests/test_NAME.py::TestCLASS::test_NAME",
        ),
        args,
    }
}

fn args(root: &Path, target: &str) -> Result<Vec<String>, String> {
    let asked = asked(target)?;
    let mut node = Checkout::at(root)?.test_file(asked.path, is_a_test_file)?;
    if node.starts_with(READS_ARGUMENTS_FROM_A_FILE) {
        node.insert_str(0, "./");
    }
    if let Some(test) = asked.test {
        node = format!("{node}::{test}");
    }
    Ok(vec![node])
}

fn is_a_test_file(file: &Path) -> bool {
    let stem = file.file_stem().and_then(|stem| stem.to_str());
    file.extension().is_some_and(|extension| extension == "py")
        && stem.is_some_and(|stem| {
            stem.starts_with("test") || stem.ends_with("_test") || stem.ends_with("_tests")
        })
}
