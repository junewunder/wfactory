use std::path::Path;

use secrets::Secrets;
use serde_json::Value;

use crate::report::shell::AsAJob;

pub const LEFT_OUT: &str = "LEFT_OUT";
const HOME_FOLDERS: [&str; 3] = ["/home/", "/Users/", "/root/"];
const HOME_OF_ROOT: &str = "/root";
const HOME_VARIABLES: [&str; 2] = ["$HOME", "${HOME"];

pub struct Kept {
    pub job: AsAJob,
    pub left_out: usize,
}

pub fn without_private_words(job: &AsAJob, home: Option<&Path>) -> Kept {
    let count = std::cell::Cell::new(0);
    let job = job.with_words_replaced(|words| {
        let hidden = with_secrets_hidden(words);
        words
            .iter()
            .zip(hidden)
            .map(|(word, hidden)| {
                let is_private = hidden != *word || lies_in_a_home_folder(word, home);
                count.set(count.get() + usize::from(is_private));
                is_private.then(|| LEFT_OUT.to_owned())
            })
            .collect()
    });
    Kept {
        job,
        left_out: count.get(),
    }
}

fn with_secrets_hidden(words: &[String]) -> Vec<String> {
    let mut hidden = Value::from(words.to_vec());
    Secrets::default().hide_in(&mut hidden);
    let hidden = hidden.as_array().into_iter().flatten();
    hidden
        .map(|word| word.as_str().unwrap_or_default().to_owned())
        .collect()
}

fn lies_in_a_home_folder(word: &str, home: Option<&Path>) -> bool {
    let follows_a_short_flag = |at: usize| at == 2 && word.starts_with('-');
    let begins_a_path = |at: usize| {
        let before = word[..at].chars().next_back();
        follows_a_short_flag(at)
            || before.is_none_or(|c| !(c.is_alphanumeric() || "_-.~".contains(c)))
    };
    let ends_a_name = |at: usize| {
        let after = word[at..].chars().next();
        after.is_none_or(|c| !(c.is_alphanumeric() || "_-.".contains(c)))
    };
    let names_one = HOME_FOLDERS
        .iter()
        .any(|folder| word.match_indices(folder).any(|(at, _)| begins_a_path(at)));
    let is_below_this_one = home
        .and_then(Path::to_str)
        .into_iter()
        .chain([HOME_OF_ROOT])
        .filter(|home| home.trim_end_matches('/').len() > 1)
        .any(|home| {
            word.match_indices(home)
                .any(|(at, _)| begins_a_path(at) && ends_a_name(at + home.len()))
        });
    let begins_with_a_tilde = word.match_indices('~').any(|(at, _)| {
        let after = word[at + 1..].chars().next();
        begins_a_path(at)
            && !word[..at].ends_with('/')
            && after.is_none_or(|c| c == '/' || c.is_ascii_alphabetic())
    });
    names_one
        || is_below_this_one
        || begins_with_a_tilde
        || HOME_VARIABLES.iter().any(|name| word.contains(name))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::lies_in_a_home_folder;

    #[test]
    fn a_word_that_names_a_home_folder_anywhere_is_told_from_one_that_only_looks_like_it() {
        let home = Path::new("/var/people/ada");
        for word in [
            "/home/ada/x",
            "--out=/Users/ada/x",
            "file:///home/ada",
            "/root",
            "/root/x",
            "/var/people/ada",
            "-I/var/people/ada/include",
            "-L/home/ada/lib",
            "~",
            "~/x",
            "--config=~/x",
            "$HOME/x",
            "a:/home/ada/b",
        ] {
            assert!(lies_in_a_home_folder(word, Some(home)), "{word}");
        }
        for word in [
            "src/home/index.ts",
            "https://example.org/home/x",
            "HEAD~1",
            "/rooted",
            "/var/people/adam",
            "./home/x",
            "tests/root/x",
        ] {
            assert!(!lies_in_a_home_folder(word, Some(home)), "{word}");
        }
        assert!(!lies_in_a_home_folder("/usr/lib", Some(Path::new("/"))));
    }
}
