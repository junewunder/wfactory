use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::JobName;
use crate::service::unit_words;
use crate::show::Props;

pub(crate) const SERVICE_PROPERTIES: &str = "Id,LoadState,ActiveState,SubState,NRestarts,WorkingDirectory,FragmentPath,ExecMainStartTimestamp,StateChangeTimestamp,RestartUSec,RestartSteps,RestartMaxDelayUSec";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceState {
    Runs,
    WaitsToRestart,
    GivenUp,
    Down,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceSeen {
    pub name: JobName,
    pub state: ServiceState,
    pub dir: PathBuf,
    pub command: Vec<String>,
    pub output: Option<PathBuf>,
    pub restarts: u32,
    pub waited_to_restart: Duration,
    pub started_at: Option<jiff::Timestamp>,
    pub changed_at: Option<jiff::Timestamp>,
}

struct Waits {
    first: Duration,
    steps: u32,
    longest: Option<Duration>,
}

impl Waits {
    fn before_restart(&self, restart: u32) -> Duration {
        let Some(longest) = self.longest.filter(|longest| *longest > self.first) else {
            return self.first;
        };
        if restart <= 1 || self.steps == 0 || self.first.is_zero() {
            return self.first;
        }
        if restart > self.steps {
            return longest;
        }
        let grown = longest.as_secs_f64() / self.first.as_secs_f64();
        let part = f64::from(restart - 1) / f64::from(self.steps);
        self.first.mul_f64(grown.powf(part))
    }

    fn before_all(&self, restarts: u32) -> Duration {
        let growing = restarts.min(self.steps.saturating_add(1));
        let grew: Duration = (1..=growing).map(|one| self.before_restart(one)).sum();
        let alike = self
            .before_restart(restarts)
            .checked_mul(restarts - growing);
        grew.saturating_add(alike.unwrap_or(Duration::MAX))
    }
}

pub(crate) fn parse_services(
    text: &str,
    prefix: &str,
    unit_text: &dyn Fn(&Path) -> Option<String>,
) -> Vec<ServiceSeen> {
    let mut seen: Vec<ServiceSeen> = text
        .split("\n\n")
        .filter_map(|block| parse_service(&Props::parse(block), prefix, unit_text))
        .collect();
    seen.sort_by(|one, other| one.name.cmp(&other.name));
    seen
}

fn parse_service(
    props: &Props<'_>,
    prefix: &str,
    unit_text: &dyn Fn(&Path) -> Option<String>,
) -> Option<ServiceSeen> {
    let name = props.text("Id").ok()?.strip_suffix(".service")?;
    if !name.starts_with(prefix) || props.text("LoadState").ok()? != "loaded" {
        return None;
    }
    let state = match (
        props.text("ActiveState").ok()?,
        props.text("SubState").ok()?,
    ) {
        ("activating", "auto-restart" | "auto-restart-queued") => ServiceState::WaitsToRestart,
        ("failed", _) => ServiceState::GivenUp,
        ("inactive", _) => ServiceState::Down,
        _ => ServiceState::Runs,
    };
    let waits = Waits {
        first: props.span("RestartUSec").unwrap_or_default(),
        steps: props.count("RestartSteps").unwrap_or(0),
        longest: props.span("RestartMaxDelayUSec"),
    };
    let restarts = props.count("NRestarts").unwrap_or(0);
    let text = unit_text(Path::new(props.text("FragmentPath").ok()?))?;
    Some(ServiceSeen {
        name: JobName::new(name).ok()?,
        state,
        dir: PathBuf::from(props.text("WorkingDirectory").ok()?),
        command: setting(&text, "ExecStart=")
            .map(unit_words)
            .unwrap_or_default(),
        output: setting(&text, "StandardOutput=append:")
            .map(|path| PathBuf::from(path.replace("%%", "%"))),
        restarts,
        waited_to_restart: waits.before_all(restarts),
        started_at: props.timestamp("ExecMainStartTimestamp"),
        changed_at: props.timestamp("StateChangeTimestamp"),
    })
}

fn setting<'text>(unit: &'text str, key: &str) -> Option<&'text str> {
    unit.lines().find_map(|line| line.strip_prefix(key))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use super::{ServiceState, Waits, parse_services};
    use crate::{JobName, Service, systemd_unit_text};

    const WAITS: &str = "Id=wf-keeper-0a1b2c3d.service
LoadState=loaded
ActiveState=activating
SubState=auto-restart
StateChangeTimestamp=Fri 2026-12-25 04:38:48.539341 UTC
RestartUSec=5s
RestartSteps=5
RestartMaxDelayUSec=5min
NRestarts=300
ExecMainStartTimestamp=Fri 2026-12-25 04:38:47.000000 UTC
WorkingDirectory=/work/a shed
FragmentPath=/units/wf-keeper-0a1b2c3d.service";

    fn unit() -> String {
        systemd_unit_text(&Service {
            name: JobName::new("wf-keeper-0a1b2c3d").unwrap(),
            description: String::from("a keeper"),
            command: [
                "/work/a shed/run/toy",
                "--state-dir",
                "/50% $of \"it\"",
                "keep",
            ]
            .map(String::from)
            .to_vec(),
            dir: PathBuf::from("/work/a shed"),
            env: BTreeMap::new(),
            output: PathBuf::from("/50% of it/keeper.out"),
        })
    }

    fn parse(text: &str) -> Vec<super::ServiceSeen> {
        parse_services(text, "wf-keeper-", &|path| {
            (path == Path::new("/units/wf-keeper-0a1b2c3d.service")).then(unit)
        })
    }

    #[test]
    fn a_service_is_read_with_the_command_and_output_its_unit_was_written_with() {
        let [seen] = &parse(WAITS)[..] else {
            panic!("not one service");
        };
        assert_eq!(seen.state, ServiceState::WaitsToRestart);
        assert_eq!(seen.dir, Path::new("/work/a shed"));
        assert_eq!(
            seen.command,
            [
                "/work/a shed/run/toy",
                "--state-dir",
                "/50% $of \"it\"",
                "keep"
            ]
        );
        assert_eq!(
            seen.output.as_deref(),
            Some(Path::new("/50% of it/keeper.out"))
        );
        assert_eq!(seen.restarts, 300);
        assert_eq!(
            seen.started_at,
            Some("2026-12-25T04:38:47Z".parse().unwrap())
        );
    }

    #[test]
    fn each_state_is_told_apart_and_a_removed_or_foreign_service_is_left_out() {
        let states = [
            ("active", "running", ServiceState::Runs),
            (
                "activating",
                "auto-restart-queued",
                ServiceState::WaitsToRestart,
            ),
            ("failed", "failed", ServiceState::GivenUp),
            ("inactive", "dead", ServiceState::Down),
        ];
        for (active, sub, state) in states {
            let text = WAITS
                .replace("=activating", &format!("={active}"))
                .replace("=auto-restart", &format!("={sub}"));
            assert_eq!(parse(&text)[0].state, state, "{active} {sub}");
        }
        for (from, to) in [
            ("LoadState=loaded", "LoadState=not-found"),
            ("Id=wf-keeper-", "Id=wf-other-"),
            ("/units/", "/elsewhere/"),
        ] {
            assert_eq!(parse(&WAITS.replace(from, to)), [], "{to}");
        }
        assert_eq!(parse(""), []);
        assert_eq!(parse(&format!("{WAITS}\n\n{WAITS}\n")).len(), 2);
    }

    #[test]
    fn the_waits_grow_as_systemd_grows_them_and_stay_alike_where_it_knows_no_growth() {
        let seconds = |waits: &Waits, restarts| waits.before_all(restarts).as_secs();
        let grows = Waits {
            first: Duration::from_secs(5),
            steps: 5,
            longest: Some(Duration::from_secs(300)),
        };
        assert_eq!(
            [0, 1, 2, 5, 6, 300].map(|restarts| seconds(&grows, restarts)),
            [0, 5, 16, 232, 532, 88_732]
        );
        let alike = Waits {
            steps: 0,
            longest: None,
            ..grows
        };
        assert_eq!(seconds(&alike, 300), 1500);
    }
}
