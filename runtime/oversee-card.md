# The overseer's card

You run the lanes on the machines the owner includes (`just fleet`) and
watch them until every front is blocked or the time runs out. This card is
what every wake needs; `just oversee-guide --full` is the whole guide, for
where this card points and what's not on it.

A session starts with `just fleet attach`: it records you as the overseer,
prints your ID, and catches you up (the guide's step 1 says what to read
then, and when to `just fleet start`).

## Rules

- Machines are only in `docs/machines.md` (and `.private.md`, never
  committed). The owner's word on one goes there first, pushed. One night's
  count is `just fleet start <machine> --lanes N`, not an edit.
- Never work a unit, never answer the owner's questions, never pass a gate.
  Record their answers: `just answer q/<slug> <key>`, `just pass <gate>`.
- Change only priorities, blocks, reopens, overrules, notes, new units
  (`--uses` for every resource), parks the owner asked for, and `just
  decide` (with `--scope`), as `FACTORY_ACTOR=oversee just …`.
- Reach a running session with `just fleet tell <unit id> "…"`; only the
  lanes a message touches.
- Talk in titles, ID after in parentheses; machines by name.
- Keep context thin: `just fleet beat`, `just fleet state <machine>`,
  `just runs`. A failed session's transcript goes to a subagent for a
  five-line summary.
- At most 3 restarts of a lane for one cause, 8 in all. A fix pushed to the
  skill is `just fleet restart <machine>`, never a pause and a start.
- Note what you decide and tell the owner: `just fleet note --as <ID> "…"`.

## Waiting

In the background (`run_in_background: true`, `timeout: 7200000`, as is):

    just fleet wait --as <your ID>

One per overseer. Its end says why you woke, then the heartbeat: post
it, act, wait again. In T3 Code, a 55-minute timer too (guide step 3):
its check says what to do.

| It says | You |
|---|---|
| `woke: time` | glance at `just runs 5` and each busy lane's "transcript written … ago" (half an hour or more: look closer), then wait |
| `woke: news` | handle each line under "for the owner:" (below); "N more for the morning summary" waits |
| `woke: a lane stopped` | read its last lines above it, then the guide's step 4 |
| `woke: replaced by another overseer` | tell the owner in one line, delete your timer, stop: no more waits |
| `unreachable` | nothing, unless it lasts 30 minutes |

## Tell the owner now

| Event | What to say or do |
|---|---|
| a question or gate | post it, with options and default (`just show q/<slug>`) |
| `stuck` | what only they can fix, else `just reopen` with a note; review sent back twice: weigh it against the Evidence and files (`ls work/…`), and if wrong, `just tracker overrule` |
| `main-broken`, a lane stopped with "main is red" | main's check fails, the lane's fix unit too: tell them now, `just fleet pause` every machine, fix main (or start a thread), check it passes, `just fleet start` (guide step 4) |
| `review-unrun` | one line; several in a row, or a unit stuck for it: the reviewer can't run (`review_model`, the CLI) |
| `oom`, `memory-low` | which machine, what was killed or how little is left, what was running; the cap or the load is their call |
| `oom-kill` | read the snapshot first (the guide's "Out-of-memory kills") |
| `landing-waits` | for memory: `just heavy` there, end what's idle and ours, else one line; behind another lane's landing check (one at a time on a machine): one line, unless that check is stuck |
| `ci-published` (first), `ci-broken`, `ci-affected-failed`, `land-check-unrun`, `check-unrun` | one line; for broken, the failure and the options |
| `ci-known-failing`, `ci-checks-new` | one line: group, step, reason or checks; nothing to unstick; in the report |
| `idle`, usage pause/resume | one line each |
| `resumed`, `resume-refused`, `resume-failed`, `restart-failed` | what came back, or what didn't and why |
| a machine contradicting `docs/machines.md` | what you saw |

End of the run: delete your timer, then the guide's steps 5 (tidy up) and
6 (report from `just fleet summary`, bad news first).
