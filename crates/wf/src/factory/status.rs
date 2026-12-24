use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;

use super::Factory;
use crate::cli::StatusArgs;
use crate::commands::open_store;
use crate::output::Output;

impl Factory {
    pub(super) fn status(
        &self,
        args: &StatusArgs,
        state_dir: &Path,
        clock: &dyn Fn() -> Timestamp,
        out: Output,
    ) -> anyhow::Result<ExitCode> {
        std::fs::create_dir_all(state_dir)?;
        let now = clock();
        let mut store = open_store(state_dir, now)?;
        let os = crate::up::systemd();
        let since = args
            .since
            .map(|since| since.at(now, &jiff::tz::TimeZone::system()))
            .transpose()
            .map_err(anyhow::Error::msg)?
            .or_else(|| {
                args.page
                    .as_ref()
                    .map(|_| now - crate::status::LANDED_ON_THE_PAGE)
            });
        let mut shown = crate::status::status(
            &mut store,
            &os,
            now,
            since,
            &crate::status::Landers {
                branch: &self.branch,
                scopes: self.scoped.as_ref(),
            },
            os::Build::running().ok().as_ref(),
        )?;
        shown.disk_usage = Some(if args.disk {
            crate::disk_usage::DiskUsage::measured_now(&mut store, now)?
        } else {
            crate::disk_usage::DiskUsage::last(state_dir, now)
        });
        shown.waits.keys = crate::status::keys_written(&mut store, &os, state_dir, now)?;
        shown.mcp_json = self.mcp_json_drift(crate::logging::git_toplevel().as_deref());
        shown.no_stack_lander = shown
            .run
            .as_ref()
            .is_some_and(|run| self.lacks_a_stack_lander(run));
        shown.with_github(lane::github_file().as_deref());
        shown.with_sign_ins(self.plans(), lane::usage_file().as_deref());
        shown.with_plans(
            self.plans(),
            lane::usage_file().as_deref(),
            *self.pause_below,
        );
        match crate::awake::may_sleep(state_dir, shown.members(), || {
            os::sleep_is_masked().unwrap_or(false)
        }) {
            Ok(affected) => shown.may_sleep = affected,
            Err(why) => tracing::warn!(
                name: "status.may_sleep_unknown",
                why,
                "status.may_sleep_unknown"
            ),
        }
        let seen = self.queue_seen(state_dir, now);
        shown.with_queue(crate::status::queue(&mut store, now, &seen)?);
        match &args.page {
            Some(to) => {
                let shows = if args.titles_only {
                    crate::status::Shows::TitlesOnly
                } else {
                    crate::status::Shows::Everything
                };
                let zone = jiff::tz::TimeZone::system();
                let page = crate::status::Page::of(&self.name, &shown, &mut store, shows, zone)?;
                out.show(&crate::status::write_page(&page, to)?)?;
            }
            None => out.show(&shown)?,
        }
        Ok(ExitCode::SUCCESS)
    }

    pub(super) fn queue_seen(
        &self,
        state_dir: &std::path::Path,
        now: Timestamp,
    ) -> crate::status::QueueSeen {
        let mut seen = crate::status::QueueSeen {
            lists_all_work: self.lane_kinds().iter().all(lane::LaneKind::work_is_listed),
            issue_kinds: self.issue_kinds(),
            ..crate::status::QueueSeen::default()
        };
        match crate::status::held_in_log(state_dir, now) {
            Ok(held) => seen.held = held,
            Err(why) => seen.unknown.push(why),
        }
        let queues: Vec<lane::IssueQueue> = self
            .kinds
            .iter()
            .filter_map(lane::LaneKind::issue_queue)
            .collect();
        if queues.is_empty() {
            return seen;
        }
        let Some(root) = crate::logging::git_toplevel() else {
            seen.unknown.push(String::from(
                "status runs outside the factory's checkout, so it cannot name the repository its issue lanes list",
            ));
            return seen;
        };
        let mut asked: Vec<(String, &str, &str)> = Vec::new();
        for queue in queues {
            let repo = match (queue.repository)(&root) {
                Ok(repo) => repo,
                Err(why) => {
                    seen.unknown.push(format!(
                        "cannot name the repository of the {} lanes: {why}",
                        queue.kind
                    ));
                    continue;
                }
            };
            if asked
                .iter()
                .any(|(r, label, kind)| *r == repo && *label == queue.label && *kind == queue.kind)
            {
                continue;
            }
            asked.push((repo.clone(), queue.label, queue.kind));
            let issues = lane::Issues::new(&self.gh, &root, &repo);
            match queue.listed_to_show(&issues, crate::status::LISTING_KEPT_FOR_STATUS) {
                Ok(listing) => seen.listed.push(crate::status::Listed {
                    repo,
                    label: queue.label.to_owned(),
                    kind: queue.kind.to_owned(),
                    listing,
                }),
                Err(error) => seen.unknown.push(format!(
                    "cannot list the open issues labelled {} in {repo}: {error}",
                    queue.label
                )),
            }
        }
        seen
    }
}

#[cfg(test)]
mod tests {
    use super::Factory;

    #[test]
    fn status_knows_all_work_only_when_no_lane_takes_from_a_tracker_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let queue = lane::IssueQueue {
            repository: |_| Err(String::from("no repository")),
            label: "ready",
            kind: "issue",
            prerequisites: None,
            holds: None,
        };
        let knows = |factory: &Factory| {
            factory
                .queue_seen(dir.path(), jiff::Timestamp::UNIX_EPOCH)
                .lists_all_work
        };
        assert!(knows(&Factory::new("f")));
        let issues = Factory::new("f").issue_lane("issues", queue);
        assert!(knows(&issues));
        let issues = issues.queued_lane("measurements", &["measuring"]);
        assert!(knows(&issues));
        assert!(!knows(&issues.lane("board", |_| {
            Ok(lane::Took::Nothing(tracker::Wait::Empty))
        })));
    }
}
