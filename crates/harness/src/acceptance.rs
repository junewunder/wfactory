use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
use wf::{Candidate, Cx, Judged, Measured, RunCheck, SignedDuration, Stop, Workspace};

const ONE_LINE: &str =
    "Put exactly one nonempty command line in the acceptance block and close the fence.";

pub fn command(body: &str) -> Result<Option<String>, String> {
    let mut found = None;
    let mut events = Parser::new(body).into_offset_iter();
    while let Some((event, range)) = events.next() {
        let Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) = event else {
            continue;
        };
        if info.as_ref() != "acceptance" {
            continue;
        }
        if found.is_some() {
            return Err("The issue body has more than one acceptance block. Keep only one.".into());
        }
        let mut text = String::new();
        for (event, _) in events.by_ref() {
            match event {
                Event::Text(part) => text.push_str(&part),
                Event::End(TagEnd::CodeBlock) => break,
                _ => {}
            }
        }
        let line = text.strip_suffix('\n').unwrap_or(&text);
        if body[range].lines().count() != 3
            || line.trim().is_empty()
            || line.contains(['\0', '\r', '\n'])
        {
            return Err(ONE_LINE.into());
        }
        found = Some(line.to_owned());
    }
    Ok(found)
}

pub fn measure(
    cx: &mut Cx<'_>,
    workspace: &Workspace,
    candidate: &Candidate,
    command: &str,
) -> Result<Judged, Stop> {
    let commit = candidate.commit();
    let span = tracing::info_span!(
        "acceptance",
        unit = cx.unit().0,
        attempt = cx.attempt(),
        commit
    );
    let _entered = span.enter();
    let repo = cx.repo().clone();
    let check = cx.observe(workspace, "acceptance", |tree| -> wf::anyhow::Result<_> {
        let base = repo.own_changes_start(&tree.base, commit)?;
        let exe = os::executable()?;
        Ok(RunCheck {
            name: "acceptance".into(),
            command: [
                &exe.to_string_lossy(),
                "proof",
                "goal-check",
                "--base",
                &base,
                "--",
                "sh",
                "-c",
                command,
            ]
            .map(String::from)
            .into(),
            time_limit: SignedDuration::from_mins(30),
            ..crate::check()
        })
    })?;
    let measured = cx.measure(workspace, &[check])?;
    Ok(answer(commit, &measured))
}

fn answer(commit: &str, measured: &[Measured]) -> Judged {
    let [one] = measured else {
        return Judged::NoVerdict {
            why: "expected one acceptance measurement".into(),
        };
    };
    if one.commit != commit {
        return Judged::NoVerdict {
            why: format!("measured {} instead of {commit}", one.commit),
        };
    }
    match &one.judged {
        Judged::Pass => Judged::Pass,
        Judged::Fail { exit: Some(1), why } => Judged::Fail {
            exit: Some(1),
            why: one
                .output_tail
                .as_deref()
                .and_then(|output| output.trim_end().lines().next_back())
                .unwrap_or(why)
                .to_owned(),
        },
        Judged::Fail { why, .. } | Judged::NoVerdict { why } => {
            Judged::NoVerdict { why: why.clone() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_fenced_block_with_the_exact_info_string_is_a_command() {
        let examples = [
            "    ```acceptance\n    indented\n    ```",
            "<!--\n```acceptance\nhidden\n```\n-->",
            "````md\n```acceptance\nnested\n```\n````",
            "```acceptance example\nexample\n```",
        ]
        .join("\n\n");
        assert_eq!(command(&examples), Ok(None));
        let line = "grep -q 'hello reader' greeting.txt";
        let body = format!("{examples}\n\n~~~ acceptance  \r\n{line}\r\n~~~~\r\n");
        assert_eq!(command(&body), Ok(Some(line.into())));
    }

    #[test]
    fn only_a_verdict_on_this_candidate_can_pass_or_send_findings() {
        for judged in [
            Judged::Pass,
            Judged::Fail {
                exit: None,
                why: "timed out".into(),
            },
            Judged::Fail {
                exit: Some(2),
                why: "unexpected exit".into(),
            },
        ] {
            let results = [Measured {
                check: "acceptance".into(),
                commit: "c1".into(),
                tree: None,
                judged,
                output_tail: None,
            }];
            assert!(matches!(answer("c2", &results), Judged::NoVerdict { .. }));
            if results[0].judged != Judged::Pass {
                assert!(matches!(answer("c1", &results), Judged::NoVerdict { .. }));
            }
        }
    }

    #[test]
    fn an_empty_multiline_or_unclosed_block_is_refused() {
        for inside in [
            "```",
            "\t\n```",
            "\ntrue\n```",
            "true\n\n```",
            "true",
            "true\n~~~",
        ] {
            let body = format!("```acceptance\n{inside}");
            assert_eq!(command(&body), Err(ONE_LINE.into()), "{body}");
        }
    }
}
