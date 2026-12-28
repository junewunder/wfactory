use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use serde::Serialize;

pub const SIGN_IN_WARNED_AHEAD: SignedDuration = SignedDuration::from_hours(7 * 24);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SignInLine {
    pub provider: lane::Plan,
    pub signed_in: bool,
    pub ends_at: Option<Timestamp>,
    pub says: String,
}

impl SignInLine {
    pub fn of(
        provider: lane::Plan,
        sign_in: lane::WorkerSignIn,
        stop: Option<Timestamp>,
        now: Timestamp,
    ) -> Option<SignInLine> {
        let name = provider.name();
        let found = if sign_in.signed_in {
            let ends_at = sign_in.ends_at?;
            let week = now
                .saturating_add(SIGN_IN_WARNED_AHEAD)
                .unwrap_or(Timestamp::MAX);
            if ends_at >= stop.unwrap_or(week) {
                return None;
            }
            let before = match stop {
                _ if ends_at <= now => "so its lanes may start no session",
                Some(_) => "before the run stops",
                None => "within a week, and the run has no stop time",
            };
            format!(
                "the sign-in of {name} ends at {}, {before}",
                local_time(ends_at)
            )
        } else {
            format!("{name} is not signed in where the lanes run, so its lanes will pause")
        };
        Some(SignInLine {
            provider,
            signed_in: sign_in.signed_in,
            ends_at: sign_in.ends_at,
            says: format!("warning: {found}: {}", provider.how_to_sign_in()),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SignInLostAtReboot {
    pub host: String,
    pub command: String,
    pub says: String,
}

impl SignInLostAtReboot {
    pub fn of(host: &str) -> SignInLostAtReboot {
        let command = format!("gh auth login --hostname {host} --insecure-storage");
        SignInLostAtReboot {
            host: host.to_owned(),
            says: format!(
                "warning: gh can read its sign-in for {host} only while you are logged in, so after a reboot the lanes take and land nothing on GitHub until you log in at the desktop: {command} keeps the token in gh's own file instead, which is plain text"
            ),
            command,
        }
    }
}

pub(crate) fn local_time(at: Timestamp) -> String {
    at.to_zoned_datetime(TimeZone::system())
        .strftime("%Y-%m-%d %H:%M %Z")
        .to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GithubSignIn {
    GithubLogin(String),
    SignInLostAtReboot(SignInLostAtReboot),
}

pub(super) fn sign_in_lines(
    github: Option<&GithubSignIn>,
    words_warning: Option<&str>,
    sign_ins: &[SignInLine],
) -> String {
    let mut lines = match github {
        Some(GithubSignIn::GithubLogin(login)) => format!("\nwf writes on GitHub as {login}"),
        Some(GithubSignIn::SignInLostAtReboot(lost)) => format!("\n{}", lost.says),
        None => String::new(),
    };
    if let Some(warning) = words_warning {
        lines.push_str(&format!("\n{warning}"));
    }
    lines.extend(sign_ins.iter().map(|line| format!("\n{}", line.says)));
    lines
}
