#!/bin/sh
@MARK@ @NAME@
# Starts a build that is there, because a client gives up on its server sooner than cargo
# builds one: this checkout's release build, else the main checkout's, else a run's copy,
# passing over any that cannot open the state.
#
# With none, it answers the client itself while one build runs in the background, then
# becomes the real server on the same stdin and stdout. It takes one line at a time and
# nothing after it, which is what the shell's read does on a pipe, so the server finds
# every later request where the client put it. The one line it holds goes along in a file.
#
# In a checkout of a stranger's branch it neither builds nor starts what lies there: only the
# main checkout's build or a run's copy, else it says whose code it withheld.
#
# With no cargo either, it builds and writes nothing, and says what is missing instead.
#
# It works at the top of the checkout it is in, whatever folder it is started from.
top=$(CDPATH= cd -- "$(dirname -- "$0")@TO_TOP@" && pwd) && cd "$top" || exit 1
kept=$(git rev-parse --path-format=absolute --git-dir)/wf-build
mine=$kept/$$
IFS='
'

@WHOSE@
own_builds() {
  ls -t @OF_THIS@ 2>/dev/null
}

# A build that finds no state to open will make one.
no_state_is_there_yet() {
  [ $? -eq @NO_STATE_EXIT@ ]
}

opens_the_state() {
  @ANSWERS_ITSELF@=1 "$1" job list </dev/null >/dev/null 2>&1 || no_state_is_there_yet
}

build() {
  for built in $(own_builds); do
    opens_the_state "$built" && echo @BUILT@ >"$kept/outcome" && return
  done
  if {
    export CARGO_TERM_COLOR=never
    @CARGO_BUILD@ -q &&
      { @ANSWERS_ITSELF@=1 @CARGO_RUN@ job list >/dev/null || no_state_is_there_yet; }
  } </dev/null >"$kept/log" 2>&1 9>&-; then
    echo @BUILT@ >"$kept/outcome"
  else
    { echo @BUILD_FAILED@ && awk 'NF { last = $0 } END { print substr(last, 1, 1000) }' "$kept/log"; } >"$kept/outcome"
  fi
}

holds=$(whose "$top")
if [ "${1-}" = build ]; then
  [ "$holds" = own ] && build
  exit
fi

main=$(main_checkout)
for built in $(builds_to_start); do
  opens_the_state "$built" && exec "$built" mcp
done

on() {
  case "$state $1" in
@TRANSITIONS@
  *) echo "@MACHINE@: cannot $1 while $state" >&2 && exit 70 ;;
  esac
}

# The lock is held by the build alone, so it is free again however the build ends.
start_build() {
  rm -f "$mine"
  mkdir -p "$kept"
  exec 9>>"$kept/lock"
  if flock -w 0.2 9; then
    rm -f "$kept/outcome"
    setsid sh "$top/@LAUNCHER@" build </dev/null >/dev/null 2>&1 &
  fi
  exec 9>&-
}

tell_when_built() {
  (
    exec 9>>"$kept/lock"
    flock -s 9 >/dev/null
    cp "$kept/outcome" "$mine.new" ||
      printf '@BUILD_FAILED@\nthe build was stopped before it ended\n' >"$mine.new"
    mv "$mine.new" "$mine"
    exec 9>&-
    kill -0 $$ || { rm -f "$mine" && exit; }
    printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}'
  ) </dev/null 2>/dev/null &
  telling=$!
}

hear_the_build() {
  [ "$state" = @BUILDING@ ] && [ -f "$mine" ] || return 0
  { read -r how && read -r why; } <"$mine"
  on "$how"
}

# The branch can change under a session that waits.
look_again_whose() {
  case $state in
  @BUILDING@ | @FAILED@ | @READY@)
    holds=$(whose "$top")
    [ "$holds" = own ] || on @CODE_IS_A_STRANGERS@
    ;;
  esac
}

hand_over() {
  printf '%s\n' "$1" >"$mine"
  on @SERVER_TAKES_OVER@
  for built in $(own_builds); do
    opens_the_state "$built" && exec "$built" mcp --handed-over "$mine"
  done
  exec @CARGO_RUN@ mcp --handed-over "$mine"
}

@STAND_IN@
say_where_it_stands() {
  tool=
  versions='@VERSIONS@'
  case $state in
  @NO_TOOLCHAIN@)
    versions=
    text="This repository has a harness, @NAME@, that gives a session its checks, jobs, guides and guards, and this session has none of them: it is a Rust program, this machine has no build of it that runs, and there is no cargo on the PATH to build one. Ask the person first, then install a Rust toolchain with \`curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y\`, or put ~/.cargo/bin on the PATH if cargo is already there. A session started after that, from an app that has the new PATH, builds the harness and gets its tools."
    ;;
  @WITHHELD@)
    versions=
    text="This session has none of the tools of the harness, @NAME@: $top holds $holds, which is not the project's own code, so its harness was neither built nor started. A session gets the tools here once the main checkout is on a branch of the project and has a build, with this code in a worktree of its own. $(how_to_run_it status)"
    ;;
  @FAILED@)
    tool=@BUILD_AGAIN@
    text="The harness of @NAME@ could not be built, so this session has none of its tools. The last line of the error is: $why. The whole output is in $kept/log. Run \`@CARGO_BUILD@\` in $top to see it fail, mend what it says, then call @BUILD_AGAIN@: it builds once more, and the tools come to this session when that is done."
    ;;
  *)
    text="The harness of @NAME@ is being built, which can take minutes, and this session has none of its tools until then. They come to this session by themselves when the build is done, and the first answer of one says what this session has to know. Work that needs none of them can start now."
    ;;
  esac
}

state=@INITIAL@
why=
telling=
look_again_whose
if [ "$state" = @WITHHELD@ ]; then
  :
elif command -v cargo >/dev/null 2>&1; then
  start_build
else
  on @TOOLCHAIN_MISSING@
fi
while IFS= read -r line || [ -n "$line" ]; do
  hear_the_build
  look_again_whose
  [ "$state" = @READY@ ] && hand_over "$line"
  say_where_it_stands
  answer "$line"
  if [ $? -eq 3 ]; then
    on @BUILD_ASKED_AGAIN@
    start_build
    telling=
  fi
  [ "$state" != @BUILDING@ ] || [ -n "$telling" ] || tell_when_built
done
on @CLIENT_CLOSED@
[ -z "$telling" ] || kill "$telling" 2>/dev/null
[ "$kept" = /wf-build ] || rm -f "$mine" "$mine.new"
