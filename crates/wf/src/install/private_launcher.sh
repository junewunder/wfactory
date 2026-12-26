#!/bin/sh
@MARK@
program=@PROGRAM@
if [ ! -x "$program" ]; then
  printf 'wf.sh: %s is gone, so this private harness does not start: run setup --private again with a wf that is there\n' "$program" >&2
  exit 1
fi
exec "$program" "$@"
