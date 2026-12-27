#!/bin/sh
@MARK@
# Codex keeps no servers for one repository outside its checkout, so it starts this in every one.
# In a repository named below, or a worktree of it, the private harness of that repository
# answers. Anywhere else this offers no tool and says nothing. `wf remove` takes a line out.
common_dir() {
  git -C "$1" rev-parse --path-format=absolute --git-common-dir 2>/dev/null
}
@FIND_HARNESS@
serves() {
  if [ -n "$here" ] && [ -f "$1/wf.sh" ] && [ "$(common_dir "$1")" = "$here" ]; then
    exec sh "$1/wf.sh" mcp
  fi
}
has_private_harness() {
  here=$(common_dir "$top")
@SERVES@
  [ -e "$top/wf.toml" ] || [ -L "$top/wf.toml" ]
}
top=$(git rev-parse --show-toplevel 2>/dev/null) && find_harness has_private_harness

@STAND_IN@
text=
tool=
versions=
while IFS= read -r line || [ -n "$line" ]; do
  answer "$line"
done
