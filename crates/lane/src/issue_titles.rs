use std::collections::BTreeMap;
use std::path::PathBuf;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::github::{hold_github, write_github};
use crate::issue_queue::{ASKED_AT_ONCE, Record, records};
use crate::issues::HELD_ELSEWHERE_RELOOK;
use crate::labels_from::Approvers;
use crate::{Issues, LabelsFrom};

const BATCHES_TOGETHER: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Vetted {
    at: Timestamp,
    title: Option<String>,
}

type Known = BTreeMap<u64, Vetted>;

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
        let file = issues.gh.backoff.file().map(|file| {
            let mut key = Sha256::new();
            key.update(issues.gh.program.as_os_str().as_encoded_bytes());
            for part in [issues.repo(), &format!("{:?}", issues.gh.words_from)] {
                key.update([0]);
                key.update(part);
            }
            file.with_added_extension(format!("titles-{:x}.json", key.finalize()))
        });
        Titles { issues, file }
    }

    fn known(&self, kept: SignedDuration) -> Known {
        let read = |file: &PathBuf| serde_json::from_slice(&std::fs::read(file).ok()?).ok();
        let mut known: Known = self.file.as_ref().and_then(read).unwrap_or_default();
        let now = self.issues.gh.clock.now();
        known.retain(|_, vetted| {
            (SignedDuration::ZERO..kept).contains(&now.duration_since(vetted.at))
        });
        known
    }

    pub(crate) fn share(&self, asked_at: Timestamp, read: &[Record]) {
        if self.issues.gh.words_from == crate::WordsFrom::Everyone {
            return;
        }
        let Some(file) = &self.file else {
            return;
        };
        let written = hold_github(file).and_then(|_held| {
            let mut known = self.known(HELD_ELSEWHERE_RELOOK);
            known.extend(vetted(asked_at, read));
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
        let missing = |known: &Known| -> Vec<u64> {
            let mut missing: Vec<u64> = numbers.to_vec();
            missing.retain(|number| !known.contains_key(number));
            missing.sort_unstable();
            missing
        };
        let mut known = self.known(kept);
        if !missing(&known).is_empty() {
            let turn = self
                .file
                .as_ref()
                .map(|file| hold_github(&file.with_extension("asked.json")));
            known.extend(self.known(kept));
            known.extend(self.asked(&missing(&known), label));
            drop(turn);
        }
        known
            .into_iter()
            .map(|(number, vetted)| (number, vetted.title))
            .collect()
    }

    fn asked(&self, missing: &[u64], label: &str) -> Known {
        let mut known = Known::new();
        let batches: Vec<&[u64]> = missing.chunks(ASKED_AT_ONCE).collect();
        let span = tracing::Span::current();
        for together in batches.chunks(BATCHES_TOGETHER) {
            std::thread::scope(|scope| {
                let asking: Vec<_> = together
                    .iter()
                    .map(|batch| scope.spawn(|| span.in_scope(|| self.ask(batch, label))))
                    .collect();
                for answer in asking {
                    known.extend(answer.join().unwrap_or_default());
                }
            });
        }
        known
    }

    fn ask(&self, batch: &[u64], label: &str) -> Known {
        let asked_at = self.issues.gh.clock.now();
        let checked = self.issues.gh.labels_from != LabelsFrom::Anyone;
        let read = records(self.issues, batch, false, checked).and_then(|mut read| {
            if checked {
                let mut approvers = Approvers::of(self.issues, label, false);
                for record in &mut read {
                    if !record.trusted && record.issue.has_label(label) {
                        record.approval(&mut approvers)?;
                    }
                }
            }
            Ok(read)
        });
        match read {
            Ok(read) => vetted(asked_at, &read).collect(),
            Err(error) => {
                tracing::warn!(name: "issues.writers_unknown", repo = self.issues.repo(), why = %error, "issues.writers_unknown");
                Known::new()
            }
        }
    }
}

fn vetted(at: Timestamp, read: &[Record]) -> impl Iterator<Item = (u64, Vetted)> {
    read.iter().map(move |record| {
        let title = record.trusted.then(|| record.issue.title.clone());
        (record.issue.number, Vetted { at, title })
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use jiff::SignedDuration;
    use serde_json::{Value, json};

    use super::Titles;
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
                    "labels": {"nodes": []}, "blockedBy": {"totalCount": 0, "nodes": []},
                    "author": author, "editor": null, "lastEditedAt": null
                });
                (format!("i{number}"), record)
            })
            .collect();
        let answer = json!({"data": {"viewer": written, "repository": records}});
        std::fs::write(dir.join("graph"), answer.to_string()).unwrap();
        std::fs::create_dir(dir.join("asked")).unwrap();
        let program = dir.join("gh");
        os::write_program(
            &program,
            format!(
                "#!/bin/sh\ncd '{}'\n: > asked/$$\nlooks=0\nwhile [ $(ls asked | wc -l) -lt {batches} ]; do\n  looks=$((looks + 1))\n  [ $looks -lt 600 ] || {{ echo 'asked in a row' >&2; exit 1; }}\n  sleep .05\ndone\ncat graph\n",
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

    #[test]
    fn what_a_lane_reads_of_an_issue_answers_the_next_status() {
        let dir = tempfile::tempdir().unwrap();
        let gh = answers_only_once_every_batch_is_asked(dir.path(), 1);
        let issues = Issues::new(&gh, dir.path(), "o/r");
        assert!(crate::issue_queue::records(&issues, &[1, 2], true, false).is_ok());
        let titles = Titles::of(&issues).among(&[1, 2], KEPT, "ready");
        assert_eq!(titles[&2].as_deref(), Some("issue 2"));
        assert_eq!(
            std::fs::read_dir(dir.path().join("asked")).unwrap().count(),
            1
        );
        assert!(
            Titles::of(&issues).known(SignedDuration::ZERO).is_empty(),
            "an answer older than asked for is asked again"
        );
    }
}
