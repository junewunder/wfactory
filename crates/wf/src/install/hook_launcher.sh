#!/bin/sh
@MARK@ @NAME@
# Answers an agent app's hook with a build that is there and never builds one: in a lane's
# session the run's own program, else this checkout's release build unless it holds a
# stranger's code, else the main checkout's, else a run's copy, passing over any from before
# the hook command. Whatever fails, it prints nothing and exits 0, since an app takes an exit
# status of 2 as a refusal.
exec 2>/dev/null
app=$1
answers() {
  said=$("$1" hook "$app") || return 1
  [ -z "$said" ] || printf '%s\n' "$said"
}

@WHOSE@
top=$(CDPATH= cd -- "$(dirname -- "$0")@TO_TOP@" && pwd) && cd "$top" || exit 0
if [ -n "$WF_SUBMIT" ]; then
  answers "$(eval "set -- $WF_SUBMIT" && printf '%s' "$1")"
else
  holds=$(whose "$top")
  main=$(main_checkout)
  IFS='
'
  for built in $(builds_to_start); do
    answers "$built" && break
  done
fi
cat >/dev/null
exit 0
