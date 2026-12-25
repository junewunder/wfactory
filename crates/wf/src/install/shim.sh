#!/bin/sh
@MARK@ @NAME@
top=$(git rev-parse --show-toplevel 2>/dev/null) || {
  echo "@NAME@: run it inside a checkout of the factory's repo, main or a worktree: this directory is not in a git checkout" >&2
  exit 1
}
[ -f "$top/@MANIFEST@" ] || {
  echo "@NAME@: run it inside a checkout of the factory's repo, main or a worktree: $top has no @MANIFEST@" >&2
  exit 1
}

@WHOSE@
holds=$(whose "$top")
if [ "$holds" != own ]; then
  main=$(main_checkout)
  export @BUILT_FROM@="$main"
  IFS='
'
  for built in $(builds_to_start); do
    "$built" job list </dev/null >/dev/null 2>&1 && exec "$built" "$@"
  done
  echo "@NAME@: $top holds $holds. That is not the project's own code, so its harness was neither built nor started, and there is no build of the project's own to run in its place. Keep the main checkout on a branch of the project, run @NAME@ there once, and check pull requests out in worktrees: then @NAME@ runs the main checkout's build in them. $(how_to_run_it "$@")" >&2
  exit 1
fi

command -v cargo >/dev/null 2>&1 || {
  echo "@NAME@: the factory is a Rust program built where it runs, and there is no cargo on the PATH: install a Rust toolchain with rustup (https://rustup.rs), or put ~/.cargo/bin on the PATH if it is installed" >&2
  exit 127
}

# This shell becomes cargo, and cargo becomes the factory once it is built, all in one
# process: while that process is named cargo, the factory is being built. The watch ends as
# soon as it is not, since whoever reads stderr to its end waits for the watch too.
say_when_the_build_is_long() {
  was_cargo=
  for tenth in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
    sleep 0.1 && read -r process <"/proc/$$/stat" || return
    case $process in
    *') '[ZX]' '*) return ;;
    *' (cargo) '*) was_cargo=yes ;;
    *) [ -z "$was_cargo" ] || return ;;
    esac
  done 2>/dev/null
  [ -z "$was_cargo" ] ||
    echo "@NAME@: building the factory from this checkout, $top: the command follows when it is built" >&2
}

export @BUILT_FROM@="$top"
(say_when_the_build_is_long </dev/null >&2 &)
exec cargo run -q --release --manifest-path "$top/@MANIFEST@" --bin @BIN@ -- "$@"
