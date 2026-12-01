A hand-written factory for test/scripts/scorecard.test.ts: its tracker's log, its run index and
events (one lane, the checkout), each session's transcript beside its row (only its result line,
for when it ended: runs/<started>-<tag>.jsonl), the landing reviews' transcripts (runs/review/,
for what each cost), and the heavy-job history (jobs/, as FACTORY_JOBS_HOME). The test copies it
to a temp folder named `fx`, the project the history's keys name, and runs in UTC.
What each session did is in the test, beside the figures it gives.
