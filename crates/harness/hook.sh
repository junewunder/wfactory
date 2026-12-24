#!/bin/sh
# a wf factory's hook launcher, written by its mcp --install: wfactory
# Answers an agent app's hook with a build that is there and never builds one: in a lane's
# session the run's own program, else this checkout's release build, else the main
# checkout's, else a run's copy, passing over any from before the hook command. Whatever
# fails, it prints nothing and exits 0, since an app takes an exit status of 2 as a refusal.
exec 2>/dev/null
app=$1
answers() {
  said=$("$1" hook "$app") || return 1
  [ -z "$said" ] || printf '%s\n' "$said"
}
cd "$(dirname "$0")/../.." || exit 0
if [ -n "$WF_SUBMIT" ]; then
  answers "$(eval "set -- $WF_SUBMIT" && printf '%s' "$1")"
else
main=$(cd "$(git rev-parse --path-format=absolute --git-common-dir)/.." && pwd)
IFS='
'
for built in $(
  ls -t target/release/wfactory crates/harness/target/release/wfactory 2>/dev/null
  ls -t "$main"/target/release/wfactory "$main"/crates/harness/target/release/wfactory 2>/dev/null
  ls -t "$main"/.wf/run/*/wfactory 2>/dev/null
); do
  answers "$built" && break
done
fi
cat >/dev/null
exit 0
