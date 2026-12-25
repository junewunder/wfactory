#!/bin/sh
@MARK@ @NAME@
# Answers an agent app's hook with a build that is there and never builds one: in a lane's
# session the run's own program, else this checkout's release build unless it holds a
# stranger's code, else the main checkout's, else a run's copy, passing over any from before
# the hook command. Whatever fails, it refuses nothing and exits 0, since an app takes an exit
# status of 2 as a refusal, and Copilot CLI takes any other than 0 as one. With nothing to say
# it prints nothing, or {} to Codex, whose stop hook must print JSON. Codex asks the person
# again whenever the command that starts this file changes, and not when this file does, so
# what may change belongs here.
exec 2>/dev/null
app=$1
said=
answers() {
  said=$("$1" hook "$app") && return
  said=
  return 1
}
say_and_end() {
  [ -n "$said" ] || [ "$app" != codex ] || said='{}'
  [ -z "$said" ] || printf '%s\n' "$said"
  cat >/dev/null
  exit 0
}

@WHOSE@
top=$(CDPATH= cd -- "$(dirname -- "$0")@TO_TOP@" && pwd) && cd "$top" || say_and_end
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
say_and_end
