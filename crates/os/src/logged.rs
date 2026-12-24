use std::borrow::Cow;
use std::ffi::OsString;
use std::path::Path;

use sha2::{Digest, Sha256};

pub const LOGGED_WHOLE_BYTES: usize = 400;

pub const LOGGED_START_BYTES: usize = 200;

pub fn logged_argv(command: &[String]) -> String {
    let args: Vec<Cow<'_, str>> = command.iter().map(|arg| logged_arg(arg)).collect();
    format!("{args:?}")
}

pub(crate) fn logged_call(program: &Path, args: &[OsString]) -> String {
    let mut words = vec![program.display().to_string()];
    words.extend(
        args.iter()
            .map(|arg| logged_arg(&arg.to_string_lossy()).into_owned()),
    );
    words.join(" ")
}

fn logged_arg(arg: &str) -> Cow<'_, str> {
    if arg.len() <= LOGGED_WHOLE_BYTES {
        return Cow::Borrowed(arg);
    }
    let start = &arg[..arg.floor_char_boundary(LOGGED_START_BYTES)];
    Cow::Owned(format!(
        "{start}... ({} bytes, sha256 {:x})",
        arg.len(),
        Sha256::digest(arg)
    ))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use super::{LOGGED_START_BYTES, LOGGED_WHOLE_BYTES, logged_arg, logged_argv, logged_call};

    fn words(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn an_argument_up_to_the_limit_is_logged_whole_and_one_byte_more_is_cut() {
        let whole = "a".repeat(LOGGED_WHOLE_BYTES);
        assert_eq!(logged_arg(&whole), whole);
        let long = "a".repeat(LOGGED_WHOLE_BYTES + 1);
        let logged = logged_arg(&long);
        assert!(logged.len() < whole.len(), "{logged}");
        assert!(logged.contains("(401 bytes, sha256 "), "{logged}");
    }

    #[test]
    fn a_long_arguments_hash_is_the_one_sha256sum_prints() {
        assert_eq!(
            logged_arg(&"a".repeat(1_000_000)),
            format!(
                "{}... (1000000 bytes, sha256 cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0)",
                "a".repeat(LOGGED_START_BYTES)
            )
        );
    }

    #[test]
    fn short_arguments_on_both_sides_of_a_long_one_stay_whole() {
        let prompt = "Greet the world.\n".repeat(4_000);
        let command = words(&["claude", &prompt, "--model", "opus", "--add-dir", "/work"]);
        let logged = logged_argv(&command);
        assert!(
            logged.starts_with(r#"["claude", "Greet the world.\n"#),
            "{logged}"
        );
        assert!(
            logged.ends_with(r#")", "--model", "opus", "--add-dir", "/work"]"#),
            "{logged}"
        );
        let args: Vec<OsString> = command[1..].iter().map(OsString::from).collect();
        let call = logged_call(Path::new("claude"), &args);
        assert!(call.starts_with("claude Greet the world.\n"), "{call}");
        assert!(call.ends_with(") --model opus --add-dir /work"), "{call}");
    }

    #[test]
    fn a_command_of_short_arguments_reads_as_it_always_did() {
        let command = words(&["sh", "-c", "echo \"hi\""]);
        assert_eq!(logged_argv(&command), format!("{command:?}"));
    }

    #[test]
    fn long_arguments_that_begin_alike_are_told_apart() {
        let shared = "Greet the world. ".repeat(4_000);
        let ending = |end: &str| logged_argv(&[format!("{shared}{end}")]);
        assert_ne!(ending("one"), ending("two"));
        assert_eq!(ending("one"), ending("one"));
    }

    #[test]
    fn a_long_argument_is_cut_between_characters_of_several_bytes() {
        for shift in 0..4 {
            let long = format!("{}{}", "a".repeat(shift), "🌍".repeat(200));
            let logged = logged_arg(&long);
            let (start, _) = logged.split_once("... (").unwrap_or_default();
            assert!(long.starts_with(start), "{logged}");
            assert!(
                (LOGGED_START_BYTES - 3..=LOGGED_START_BYTES).contains(&start.len()),
                "{logged}"
            );
        }
    }
}
