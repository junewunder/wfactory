#!/bin/sh
@MARK@ @NAME@
top=$(git rev-parse --show-toplevel 2>/dev/null) || {
  echo "@NAME@: run it inside a checkout of the factory's repo, main or a worktree: this directory is not in a git checkout" >&2
  exit 1
}
@FIND_HARNESS@
has_manifest() { [ -f "$top/@MANIFEST@" ]; }
here=$top
find_harness has_manifest || {
  missing="$top has no @MANIFEST@"
  [ "$here" = "$top" ] || missing="no @MANIFEST@ in $looked"
  printf '%s\n' "@NAME@: run it inside a checkout of the factory's repo, main or a worktree: $missing" >&2
  exit 1
}
if [ "$top" != "$here" ]; then
  CDPATH= cd -- "$top" || exit 1
  printf '%s\n' "@NAME@: using the harness in $top" >&2
fi

@WHOSE@
if [ "$1" = --running ]; then
  shift
  main=$(main_checkout)
  if [ "$(whose "$main")" = own ] || brings_no_copies "$main"; then
    IFS='
'
    for built in $(ls -t "$main"/.wf/run/*/@BIN@ 2>/dev/null); do
      exec "$built" "$@"
    done
  fi
  echo "@NAME@: no run has a copy of the factory under ${main:-$top}/.wf/run: start one with @NAME@ up, or leave out --running to build and run this checkout's factory" >&2
  exit 1
fi

copies_of_runs() {
  copies=$(ls -t "${WF_STATE_DIR:-$main/.wf}"/run/*/@BIN@) && [ -n "$copies" ] || return
  [ -n "$WF_STATE_DIR" ] || [ "$main" = "$top" ] || [ "$(whose "$main")" = own ] || brings_no_copies "$main" || return
  printf '%s\n' "$copies"
} 2>/dev/null

holds=$(whose "$top")
if [ "$holds" != own ]; then
  main=$(main_checkout)
  export @BUILT_FROM@="$main"
  IFS='
'
  for built in $(builds_to_start); do
    @ANSWERS_ITSELF@=1 "$built" job list </dev/null >/dev/null 2>&1 || [ $? -eq @NO_STATE_EXIT@ ] || continue
    exec "$built" "$@"
  done
  echo "@NAME@: $top holds $holds. That is not the project's own code, so its harness was neither built nor started, and there is no build of the project's own to run in its place. Keep the main checkout on a branch of the project, run @NAME@ there once, and check pull requests out in worktrees: then @NAME@ runs the main checkout's build in them. $(how_to_run_it "$@")" >&2
  exit 1
fi

command -v cargo >/dev/null 2>&1 || {
  echo "@NAME@: the factory is a Rust program built where it runs, and there is no cargo on the PATH: install a Rust toolchain with rustup (https://rustup.rs), or put ~/.cargo/bin on the PATH if it is installed" >&2
  exit 127
}

# While a run is open, its own build answers what the checkout's could not, with no build first.
# Each run's copy says for itself whether it is that build.
main=$(main_checkout)
IFS='
'
copies=$(copies_of_runs)
set -f
for built in $copies; do
  says=$("$built" @FOR_ITS_RUN@ "$top" -- "$@" </dev/null 2>/dev/null) && [ -n "$says" ] || continue
  printf '%s\n' "$says" >&2
  exec "$built" "$@"
done
set +f
unset IFS

# The build is a process of its own, which is gone once it ends, so the watch goes by that and by
# no name: a factory may be named as this script is. It ends with the build, since whoever reads
# stderr to its end waits for the watch too.
say_when_the_build_is_long() {
  for tenth in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    sleep 0.1 && read -r process <"/proc/$1/stat" || return
    case $process in
    *') '[ZX]' '*) return ;;
    esac
  done 2>/dev/null
  echo "@NAME@: building the factory from this checkout, $top: the command follows when it is built" >&2
}

# The compiler's words are held back, since a command that an older build runs goes without.
colour=
[ ! -t 2 ] || [ -n "$NO_COLOR$CARGO_TERM_COLOR" ] || colour=always
compiler_said=$(
  [ -z "$colour" ] || export CARGO_TERM_COLOR="$colour"
  read -r build rest 2>/dev/null </proc/self/stat &&
    (say_when_the_build_is_long "$build" </dev/null >&2 &)
  exec cargo build -q --release --manifest-path "$top/@MANIFEST@" --bin @BIN@ 2>&1 </dev/null >/dev/null
)
ended=$?
[ "$ended" -lt 128 ] || exit "$ended"

# Each build decides for itself whether it may run these words. One from before it could be
# asked knows no such command and fails, so it runs nothing.
if [ "$ended" -ne 0 ]; then
  IFS='
'
  builds=$(builds_to_start)
  set -f
  [ -z "$builds" ] || for built in $(ls -t $builds 2>/dev/null); do
    says=$("$built" @STAND_IN@ "$top" -- "$@" </dev/null 2>/dev/null) && [ -n "$says" ] || continue
    printf '%s\n' "$says" >&2
    exec "$built" "$@"
  done
  printf '%s\n' "$compiler_said" >&2
  exit "$ended"
fi

export @BUILT_FROM@="$top"
exec cargo run -q --release --manifest-path "$top/@MANIFEST@" --bin @BIN@ -- "$@"
