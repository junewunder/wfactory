use crate::Place;

const NOT_THE_PROJECTS: [&str; 5] = [
    "node_modules/",
    "node:",
    "site-packages/",
    "/lib/python",
    "<frozen ",
];

fn is_same_file(one: &str, other: &str) -> bool {
    let ends_with = |long: &str, short: &str| {
        long.strip_suffix(short)
            .is_some_and(|before| before.is_empty() || before.ends_with('/'))
    };
    ends_with(one, other) || ends_with(other, one)
}

pub fn where_a_test_failed(test_file: Option<&str>, frames: &[Place]) -> Option<Place> {
    let in_the_test = test_file.and_then(|file| {
        frames
            .iter()
            .find(|frame| is_same_file(&frame.file, file))
            .map(|frame| Place {
                file: file.to_owned(),
                line: frame.line,
            })
    });
    in_the_test.or_else(|| {
        frames
            .iter()
            .find(|frame| !NOT_THE_PROJECTS.iter().any(|not| frame.file.contains(not)))
            .cloned()
    })
}
