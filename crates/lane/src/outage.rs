use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};

use crate::github::{Backoff, Refused};
use crate::{Error, Setup};

pub const OUTAGE_FILE: &str = "github-outage.json";

const UNREACHED: [&str; 19] = [
    "could not resolve host",
    "could not resolve hostname",
    "temporary failure in name resolution",
    "no such host",
    "failed to connect to",
    "could not connect to server",
    "error connecting to",
    "connection timed out",
    "operation timed out",
    "connection refused",
    "connection reset",
    "connection closed by",
    "network is unreachable",
    "no route to host",
    "i/o timeout",
    "tls handshake timeout",
    "context deadline exceeded",
    "unexpected eof",
    "\": eof",
];
const DROPPED: [&str; 11] = [
    "closed by remote host",
    "timeout, server ",
    "send disconnect: broken pipe",
    "send failure: broken pipe",
    "the remote end hung up unexpectedly",
    "unexpected disconnect while reading sideband packet",
    "empty reply from server",
    "ssl_error_syscall",
    "ssl connection timeout",
    "the tls connection was non-properly terminated",
    "was not closed cleanly",
];
const REMOTES_REASONS: [&str; 2] = ["remote: fatal:", "remote: error:"];
const STATUS_FOLLOWS: [&str; 3] = ["http ", "returned error: ", "status code: "];
const REQUEST_TIMED_OUT: &str = "408";
const SERVER_ERROR: &str = "internal server error";
const REMOTE_REJECTED: &str = "[remote rejected]";
const REMOTES_WORDS: &str = "remote:";
const ASKS_A_REMOTE: [&str; 5] = ["push", "fetch", "ls-remote", "pull", "clone"];
const ONLY_READS_THE_CONFIG: &str = "--get-url";

fn has_a_status(line: &str, is_meant: impl Fn(&str) -> bool) -> bool {
    STATUS_FOLLOWS.iter().any(|marker| {
        line.match_indices(marker).any(|(at, _)| {
            let status: String = line[at + marker.len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            status.len() == 3 && is_meant(&status)
        })
    })
}

fn answers_with_a_server_error(line: &str) -> bool {
    line.contains(SERVER_ERROR)
        || has_a_status(line, |status| {
            status.starts_with('5') || status == REQUEST_TIMED_OUT
        })
}

fn answers_with_a_refusal(line: &str) -> bool {
    has_a_status(line, |status| {
        status.starts_with('4') && status != REQUEST_TIMED_OUT
    })
}

pub(crate) fn unreached(said: &str) -> bool {
    said.to_ascii_lowercase().lines().any(|line| {
        !answers_with_a_refusal(line) && UNREACHED.iter().any(|words| line.contains(words))
    })
}

pub fn unanswered_in(said: &str) -> Option<String> {
    let rejected = said.contains(REMOTE_REJECTED);
    let gave_a_reason = said.lines().any(|line| {
        let line = line.trim().to_ascii_lowercase();
        if line.starts_with(REMOTES_WORDS) {
            return REMOTES_REASONS
                .iter()
                .any(|reason| line.starts_with(reason));
        }
        answers_with_a_refusal(&line)
    });
    let dropped = |line: &str| !gave_a_reason && DROPPED.iter().any(|words| line.contains(words));
    said.lines()
        .map(str::trim)
        .find(|line| {
            let lower = line.to_ascii_lowercase();
            if rejected {
                return lower.contains(REMOTE_REJECTED) && lower.contains(SERVER_ERROR);
            }
            if lower.starts_with(REMOTES_WORDS) {
                return lower.contains(SERVER_ERROR);
            }
            unreached(&lower) || dropped(&lower) || answers_with_a_server_error(&lower)
        })
        .map(str::to_owned)
}

pub(crate) fn verb_of(args: &str) -> &str {
    let mut words = args.split(' ');
    while let Some(word) = words.next() {
        if word != "-c" {
            return word;
        }
        words.next();
    }
    ""
}

pub(crate) fn asks_a_remote(git_args: &str) -> bool {
    ASKS_A_REMOTE.contains(&verb_of(git_args))
        && !git_args
            .split(' ')
            .any(|word| word == ONLY_READS_THE_CONFIG)
}

pub fn outage_file(github_file: &Path) -> PathBuf {
    github_file.with_file_name(OUTAGE_FILE)
}

fn backoff(setup: &Setup<'_>) -> Backoff {
    let backoff = &setup.settings.gh.backoff;
    Backoff {
        file: backoff.file().map(outage_file),
        ..backoff.clone()
    }
}

pub(crate) fn began(setup: &mut Setup<'_>, said: &str, attempt_began: Timestamp) {
    let now = setup.clock.now();
    let backoff = backoff(setup);
    let waits = backoff.change(&mut setup.watched.outage, |calls| {
        calls.refused_what_began(attempt_began, &backoff, said, now, || None)
    });
    if let Some(Refused {
        until, refusals, ..
    }) = waits
    {
        tracing::warn!(
            name: "github.unanswered",
            holder = setup.settings.holder,
            why = said,
            until = %until,
            in_a_row = refusals,
            "github.unanswered"
        );
    }
}

pub(crate) fn began_if_unanswered(setup: &mut Setup<'_>, error: &Error, attempt_began: Timestamp) {
    if let Some(said) = error.unanswered() {
        began(setup, &said, attempt_began);
    }
}

pub(crate) fn passed(setup: &mut Setup<'_>, attempt_began: Timestamp) {
    let backoff = backoff(setup);
    if backoff.known(&setup.watched.outage).state == machines::github::State::BackingOff {
        backoff.change(&mut setup.watched.outage, |calls| {
            calls.answered(attempt_began)
        });
    }
}

pub(crate) struct Outage {
    pub until: Timestamp,
    pub why: String,
    pub look_again_after: SignedDuration,
}

pub fn github_outage(setup: &Setup<'_>, now: Timestamp) -> Option<Refused> {
    let known = backoff(setup).known(&setup.watched.outage);
    known.backing_off(now).cloned()
}

pub(crate) fn outage(setup: &Setup<'_>, now: Timestamp) -> Option<Outage> {
    let refused = github_outage(setup, now)?;
    Some(Outage {
        until: refused.until,
        why: refused.why,
        look_again_after: refused
            .until
            .duration_since(now)
            .min(crate::USAGE_RECHECK)
            .max(SignedDuration::from_secs(1)),
    })
}

pub(crate) fn wait_of_a_lander(setup: &Setup<'_>, now: Timestamp) -> Option<SignedDuration> {
    let outage = outage(setup, now)?;
    tracing::info!(
        name: "lane.waits_out_an_outage",
        holder = setup.settings.holder,
        until = %outage.until,
        why = outage.why,
        "lane.waits_out_an_outage"
    );
    Some(outage.look_again_after)
}

#[cfg(test)]
mod tests {
    use super::{asks_a_remote, unanswered_in, unreached};

    fn a_push_over_http_answered_with(status: u16) -> String {
        format!(
            "error: RPC failed; HTTP {status} curl 22 The requested URL returned error: {status}\nsend-pack: unexpected disconnect while reading sideband packet\nfatal: the remote end hung up unexpectedly"
        )
    }

    #[test]
    fn a_server_error_and_a_failed_connection_are_told_apart_from_an_answer() {
        for said in [
            "HTTP 502: Bad Gateway (https://api.github.com/graphql)",
            "non-200 OK status code: 503 Service Unavailable body: \"\"",
            "error connecting to api.github.com",
            "Post \"https://api.github.com/graphql\": EOF",
            "fatal: unable to access 'https://github.com/o/r/': The requested URL returned error: 500",
            "error: RPC failed; HTTP 504 curl 22 The requested URL returned error: 504",
            "ssh: connect to host github.com port 22: Connection timed out",
            " ! [remote rejected] wf/1 -> wf/1 (Internal Server Error)",
            "Connection to github.com closed by remote host.",
            "Timeout, server github.com not responding.",
            "client_loop: send disconnect: Broken pipe",
            "fatal: the remote end hung up unexpectedly",
            "send-pack: unexpected disconnect while reading sideband packet",
            "fatal: unable to access 'https://github.com/o/r/': Empty reply from server",
            "fatal: unable to access 'https://github.com/o/r/': OpenSSL SSL_connect: SSL_ERROR_SYSCALL in connection to github.com:443",
            "fatal: unable to access 'https://github.com/o/r/': SSL connection timeout",
            "error: RPC failed; curl 92 HTTP/2 stream 5 was not closed cleanly: CANCEL (err 8)",
        ] {
            assert_eq!(unanswered_in(said).as_deref(), Some(said.trim()));
        }
        for said in [
            "HTTP 404: Not Found (https://api.github.com/repos/o/r)",
            "HTTP 422: Validation Failed",
            "HTTP 5021",
            "GraphQL: Could not resolve to an issue",
            "remote: error: GH013: Repository rule violations found\n ! [remote rejected] wf/1 -> wf/1 (push declined due to repository rule violations)",
            "remote: the build server said HTTP 502 and connection refused\n ! [remote rejected] wf/1 -> wf/1 (pre-receive hook declined)",
            "remote: the build server said HTTP 502",
            "remote: the remote end hung up unexpectedly",
            "remote: fatal: pack exceeds maximum allowed size\nfatal: the remote end hung up unexpectedly",
            "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.",
        ] {
            assert_eq!(unanswered_in(said), None, "{said}");
        }
    }

    #[test]
    fn a_push_refused_with_a_status_is_an_answer_whatever_git_says_after_it() {
        for status in [400, 401, 403, 413, 422] {
            let said = a_push_over_http_answered_with(status);
            assert_eq!(unanswered_in(&said), None, "{said}");
        }
        for status in [408, 500, 502, 504] {
            let said = a_push_over_http_answered_with(status);
            assert_eq!(unanswered_in(&said).as_deref(), said.lines().next());
        }
        let cut_off_by_the_refusal = "error: RPC failed; HTTP 413 curl 55 Send failure: Connection reset by peer\nsend-pack: unexpected disconnect while reading sideband packet\nfatal: the remote end hung up unexpectedly";
        assert_eq!(unanswered_in(cut_off_by_the_refusal), None);
        assert!(!unreached(cut_off_by_the_refusal));
        let dropped_after_a_good_status = "error: RPC failed; HTTP 200 curl 18 transfer closed with outstanding read data remaining\nfatal: the remote end hung up unexpectedly";
        assert_eq!(
            unanswered_in(dropped_after_a_good_status).as_deref(),
            Some("fatal: the remote end hung up unexpectedly")
        );
    }

    #[test]
    fn only_a_git_command_that_asks_a_remote_can_go_unanswered() {
        assert!(asks_a_remote("push -q origin a:b"));
        assert!(asks_a_remote("-c user.name=wf fetch -q"));
        assert!(!asks_a_remote("-c user.name=wf commit -m push"));
        assert!(!asks_a_remote("worktree add fetch"));
        assert!(!asks_a_remote("ls-remote --get-url origin"));
    }
}
