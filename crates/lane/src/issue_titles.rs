use std::collections::BTreeMap;
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::Digest;

use crate::github::{hold_github, write_github};
use crate::issue_queue::{ASKED_AT_ONCE, ApprovalFields, Record, records};
use crate::issues::HELD_ELSEWHERE_RELOOK;
use crate::labels_from::Approvers;
use crate::{Issues, LabelsFrom, TakeFailed};

const BATCHES_TOGETHER: usize = 8;

#[derive(Serialize, Deserialize)]
struct Kept<T> {
    at: Timestamp,
    #[serde(alias = "title")]
    value: T,
}

type Known<T> = BTreeMap<u64, Kept<T>>;

pub(crate) struct Titles<'a> {
    issues: &'a Issues,
    file: Option<PathBuf>,
}

impl<'a> Titles<'a> {
    pub(crate) fn of(issues: &'a Issues) -> Titles<'a> {
        if issues.gh.words_from == crate::WordsFrom::WhoCanPush
            || issues.gh.labels_from != LabelsFrom::Anyone
        {
            return Titles { issues, file: None };
        }
        Self::shared(issues, None)
    }

    pub(crate) fn for_label(issues: &'a Issues, label: &str) -> Titles<'a> {
        if std::env::var_os(crate::FRESH_ISSUES_ENV).is_some() {
            return Titles { issues, file: None };
        }
        Self::shared(issues, Some(label))
    }

    fn shared(issues: &'a Issues, label: Option<&str>) -> Titles<'a> {
        let file = issues.gh.backoff.file().map(|file| {
            let mut key = issues.gh.sign_in_key();
            for part in [issues.repo(), &format!("{:?}", issues.gh.words_from)] {
                key.update([0]);
                key.update(part);
            }
            if let Some(label) = label {
                key.update(format!("\0{label}\0{:?}", issues.gh.labels_from));
                for name in crate::SIGN_IN_ENV.into_iter().chain(["GH_HOST"]) {
                    key.update([0]);
                    key.update(
                        std::env::var_os(name)
                            .unwrap_or_default()
                            .as_encoded_bytes(),
                    );
                }
                if let Some(path) = crate::forge::hosts_file()
                    && let Ok(contents) = std::fs::read(path)
                {
                    key.update([0]);
                    key.update(contents);
                }
            }
            file.with_added_extension(format!("titles-{:x}.json", key.finalize()))
        });
        Titles { issues, file }
    }

    fn known<T: DeserializeOwned>(&self, kept: SignedDuration) -> Known<T> {
        let read = |file: &PathBuf| serde_json::from_slice(&std::fs::read(file).ok()?).ok();
        let mut known: Known<T> = self.file.as_ref().and_then(read).unwrap_or_default();
        let now = self.issues.gh.clock.now();
        known.retain(|_, answer| {
            (SignedDuration::ZERO..kept).contains(&now.duration_since(answer.at))
        });
        known
    }

    pub(crate) fn share(&self, at: Timestamp, read: &[Record]) {
        if self.issues.gh.words_from == crate::WordsFrom::Everyone {
            return;
        }
        self.write(
            at,
            read.iter().map(|record| {
                let title = record.trusted.then(|| record.issue.title.clone());
                (record.issue.number, title)
            }),
        );
    }

    fn write<T: Serialize + DeserializeOwned>(
        &self,
        at: Timestamp,
        read: impl Iterator<Item = (u64, T)>,
    ) {
        let Some(file) = &self.file else {
            return;
        };
        let written = hold_github(file).and_then(|_held| {
            let mut known = self.known::<T>(HELD_ELSEWHERE_RELOOK);
            known.extend(read.map(|(number, value)| (number, Kept { at, value })));
            write_github(file, &known)
        });
        if let Err(error) = written {
            tracing::warn!(name: "issues.titles_not_shared", path = %file.display(), why = %error, "issues.titles_not_shared");
        }
    }

    pub(crate) fn among(
        &self,
        numbers: &[u64],
        kept: SignedDuration,
        label: &str,
    ) -> BTreeMap<u64, Option<String>> {
        let checked = self.issues.gh.labels_from != LabelsFrom::Anyone;
        let approval = if checked {
            ApprovalFields::Approver
        } else {
            ApprovalFields::None
        };
        self.answers(numbers, kept, |batch| {
            let mut read = records(self.issues, batch, false, approval)?;
            if checked {
                let mut approvers = Approvers::of(self.issues, label, false);
                for record in &mut read {
                    if !record.trusted && record.issue.has_label(label) {
                        record.approval(&mut approvers)?;
                    }
                }
            }
            Ok(read
                .into_iter()
                .map(|record| {
                    (
                        record.issue.number,
                        record.trusted.then_some(record.issue.title),
                    )
                })
                .collect())
        })
        .unwrap_or_default()
    }

    pub(crate) fn with_approvals<T: DeserializeOwned + Serialize + Clone + Send>(
        &self,
        numbers: &[u64],
        kept: SignedDuration,
        ask: impl Fn(&[u64]) -> Result<BTreeMap<u64, T>, TakeFailed> + Sync,
    ) -> Result<BTreeMap<u64, T>, TakeFailed> {
        self.answers(numbers, kept, |batch| {
            let at = self.issues.gh.clock.now();
            let read = ask(batch)?;
            self.write(at, read.iter().map(|(n, answer)| (*n, answer.clone())));
            Ok(read)
        })
    }

    fn answers<T: DeserializeOwned + Send>(
        &self,
        numbers: &[u64],
        kept: SignedDuration,
        ask: impl Fn(&[u64]) -> Result<BTreeMap<u64, T>, TakeFailed> + Sync,
    ) -> Result<BTreeMap<u64, T>, TakeFailed> {
        let known = || {
            let mut read = self.known::<T>(kept);
            numbers
                .iter()
                .filter_map(|n| read.remove(n).map(|answer| (*n, answer.value)))
                .collect::<BTreeMap<_, _>>()
        };
        let mut answers = known();
        if numbers.iter().all(|n| answers.contains_key(n)) {
            return Ok(answers);
        }
        let _turn = self
            .file
            .as_ref()
            .map(|file| hold_github(&file.with_extension("asked.json")));
        answers.extend(known());
        let missing: Vec<_> = numbers
            .iter()
            .copied()
            .filter(|n| !answers.contains_key(n))
            .collect();
        let batches: Vec<&[u64]> = missing.chunks(ASKED_AT_ONCE).collect();
        let span = tracing::Span::current();
        let mut failed = None;
        for together in batches.chunks(BATCHES_TOGETHER) {
            std::thread::scope(|scope| {
                let asking: Vec<_> = together
                    .iter()
                    .map(|batch| scope.spawn(|| span.in_scope(|| ask(batch))))
                    .collect();
                for answer in asking {
                    match answer.join().unwrap_or_else(|_| {
                        Err(String::from("could not read issues from GitHub").into())
                    }) {
                        Ok(read) => answers.extend(read),
                        Err(error) => {
                            tracing::warn!(name: "issues.writers_unknown", repo = self.issues.repo(), why = %error, "issues.writers_unknown");
                            failed = Some(error);
                        }
                    }
                }
            });
        }
        if answers.is_empty()
            && let Some(error) = failed
        {
            return Err(error);
        }
        Ok(answers)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jiff::SignedDuration;
    use serde_json::{Value, json};

    use super::{ApprovalFields, Titles};
    use crate::{Backoff, Gh, Issues, VirtualClock, WordsFrom};

    const KEPT: SignedDuration = SignedDuration::from_mins(5);
    const OPEN: u64 = 250;

    fn answers_only_once_every_batch_is_asked(dir: &Path, batches: usize) -> Gh {
        let written = json!({"login": "keeper", "__typename": "User"});
        let records: serde_json::Map<String, Value> = (1..=OPEN)
            .map(|number| {
                let author = if number == 7 {
                    json!({"login": "stranger", "__typename": "User"})
                } else {
                    written.clone()
                };
                let record = json!({
                    "number": number, "title": format!("issue {number}"), "state": "OPEN",
                    "labels": {"nodes": [{"name":"ready"}]}, "blockedBy": {"totalCount": 0, "nodes": []},
                    "labelings": {
                        "pageInfo": {"startCursor":null,"hasPreviousPage":false},
                        "nodes":[{"createdAt":"2026-01-01T00:00:00Z",
                            "actor": {"login": if number == 205 {"keeper"} else {"other"}, "__typename":"User"},
                            "label":{"name":"ready"}}]
                    },
                    "assignees": {"nodes": if number == 101 {vec![written.clone()]} else {vec![]}},
                    "author": author, "editor": null, "lastEditedAt": null
                });
                (format!("i{number}"), record)
            })
            .collect();
        for limit in [100, 200, 300] {
            let page: Vec<_> = (1..=OPEN.min(limit)).map(|number| json!({
                "number":number,"title":"unchecked", "state":"OPEN","createdAt":"2026-01-01T00:00:00Z"
            })).collect();
            std::fs::write(
                dir.join(format!("list-{limit}")),
                serde_json::to_vec(&page).unwrap(),
            )
            .unwrap();
        }
        let answer = json!({"data": {"viewer": written, "repository": records}});
        std::fs::write(dir.join("graph"), answer.to_string()).unwrap();
        std::fs::create_dir(dir.join("asked")).unwrap();
        let program = dir.join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncd '{}'\ncase \"$*\" in\n'issue list '*) while [ \"$1\" != --limit ]; do shift; done; exec cat list-\"$2\";;\n'api repos/'*) echo \"$2\" >> roles; echo '{{\"permission\":\"write\",\"role_name\":\"write\"}}'; exit 0;;\nesac\n: > asked/$$\nlooks=0\nwhile [ $(ls asked | wc -l) -lt {batches} ]; do\n  looks=$((looks + 1))\n  [ $looks -lt 600 ] || {{ echo 'asked in a row' >&2; exit 1; }}\n  sleep .05\ndone\ncase \"$*\" in *'i101:issue('*) test ! -f fail-middle || exit 1;; esac\ncat graph\n",
                dir.display()
            ),
        )
        .unwrap();
        Gh {
            program,
            words_from: WordsFrom::SignedInAccount,
            backoff: Backoff {
                file: Some(dir.join("github.json")),
                ..Backoff::default()
            },
            ..Gh::on(VirtualClock::new(jiff::Timestamp::UNIX_EPOCH))
        }
    }

    #[test]
    fn titles_are_asked_for_all_at_once_and_only_by_the_first_to_want_them() {
        let dir = tempfile::tempdir().unwrap();
        let gh = answers_only_once_every_batch_is_asked(dir.path(), 3);
        let issues = Issues::new(&gh, dir.path(), "o/r");
        let numbers: Vec<u64> = (1..=OPEN).collect();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let titles = Titles::of(&issues).among(&numbers, KEPT, "ready");
                    assert_eq!(titles.len(), numbers.len());
                    assert_eq!(titles[&8].as_deref(), Some("issue 8"));
                    assert_eq!(titles[&7], None, "another account wrote it");
                });
            }
        });
        let asked = || std::fs::read_dir(dir.path().join("asked")).unwrap().count();
        assert_eq!(asked(), 3, "one call for each hundred issues");

        let everyone = Gh {
            words_from: WordsFrom::SignedInAccountAnd(&["stranger"]),
            ..gh.clone()
        };
        let issues = Issues::new(&everyone, dir.path(), "o/r");
        let titles = Titles::of(&issues).among(&[7], KEPT, "ready");
        assert_eq!(
            titles[&7].as_deref(),
            Some("issue 7"),
            "what one factory may not read is no answer for another that may"
        );
    }

    const QUEUE: crate::IssueQueue = crate::IssueQueue {
        repository: |_| Ok(String::from("o/r")),
        label: "ready",
        kind: "issue",
        prerequisites: None,
        holds: None,
    };

    #[test]
    fn status_with_mine_asks_batches_together_and_shares_approvals_and_assignments_for_five_minutes()
     {
        for words_from in [
            WordsFrom::Everyone,
            WordsFrom::SignedInAccount,
            WordsFrom::WhoCanPush,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let gh = Gh {
                words_from,
                ..answers_only_once_every_batch_is_asked(dir.path(), 3)
            };
            let status = || {
                QUEUE
                    .listed_for_operator(&Issues::new(&gh, dir.path(), "o/r"), KEPT)
                    .unwrap()
            };
            let asked = || std::fs::read_dir(dir.path().join("asked")).unwrap().count();
            let (listing, others) = status();
            assert!(listing.complete);
            assert_eq!(listing.issues.len(), OPEN as usize);
            assert_eq!(
                others,
                (1..=OPEN).filter(|n| ![101, 205].contains(n)).collect()
            );
            if words_from == WordsFrom::SignedInAccount {
                assert_eq!(listing.issues[6].title, crate::TITLE_LEFT_OUT);
            }
            assert_eq!(asked(), 3);
            gh.clock.sleep(KEPT - SignedDuration::from_secs(1));
            assert_eq!(status(), (listing, others));
            assert_eq!(
                asked(),
                3,
                "reuse all three batches across status reads for {words_from:?}"
            );
            if words_from == WordsFrom::WhoCanPush {
                assert_eq!(
                    std::fs::read_to_string(dir.path().join("roles"))
                        .unwrap()
                        .lines()
                        .count(),
                    2
                );
            }
            gh.clock.sleep(SignedDuration::from_secs(1));
            assert!(status().0.complete);
            assert_eq!(asked(), 6);
        }
    }

    #[test]
    fn status_with_mine_retries_only_the_batch_it_could_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let gh = answers_only_once_every_batch_is_asked(dir.path(), 3);
        let issues = Issues::new(&gh, dir.path(), "o/r");
        let fail = dir.path().join("fail-middle");
        std::fs::write(&fail, "").unwrap();
        let (listing, others) = QUEUE.listed_for_operator(&issues, KEPT).unwrap();
        assert!(!listing.complete);
        assert_eq!(listing.issues.len(), 150);
        assert_eq!(others.len(), 149);
        std::fs::remove_file(fail).unwrap();
        let (listing, others) = QUEUE.listed_for_operator(&issues, KEPT).unwrap();
        assert!(listing.complete);
        assert_eq!(others.len(), 248);
        assert_eq!(
            std::fs::read_dir(dir.path().join("asked")).unwrap().count(),
            4
        );
    }

    #[test]
    fn what_a_lane_reads_of_an_issue_answers_the_next_status() {
        let dir = tempfile::tempdir().unwrap();
        let gh = answers_only_once_every_batch_is_asked(dir.path(), 1);
        let issues = Issues::new(&gh, dir.path(), "o/r");
        assert!(crate::issue_queue::records(&issues, &[1, 2], true, ApprovalFields::None).is_ok());
        let titles = Titles::of(&issues).among(&[1, 2], KEPT, "ready");
        assert_eq!(titles[&2].as_deref(), Some("issue 2"));
        assert_eq!(
            std::fs::read_dir(dir.path().join("asked")).unwrap().count(),
            1
        );
        assert!(
            Titles::of(&issues)
                .known::<Option<String>>(SignedDuration::ZERO)
                .is_empty(),
            "an answer older than asked for is asked again"
        );
    }
}
