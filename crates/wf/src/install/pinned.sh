#!/bin/sh
@MARK@
# `sh wf.sh COMMAND` runs the wf this repository pins. The first run on a machine fetches it,
# and `sh wf.sh get` does that and nothing else. What was fetched is unpacked only when it has
# the checksum below, which came here through a commit and never comes from where the archive is.
#
# Started as an agent app's server it fetches nothing: without the program it answers the app
# itself, and says how a person gets it.
#
# Every sh runs this file, so it holds only what dash and the bash 3.2 of macOS both know.
version=@PINNED@
releases='@RELEASES@'
systems='@SYSTEMS@'
checksum_for() {
  case $1 in
@CHECKSUMS@
  esac
}

fail() {
  printf 'wf.sh: %s\n' "$1" >&2
  exit 1
}

here="$(uname -s) $(uname -m)"
case $here in
'Linux x86_64' | 'Linux amd64') system=x86_64-unknown-linux-musl ;;
'Linux aarch64' | 'Linux arm64') system=aarch64-unknown-linux-musl ;;
'Darwin x86_64') system=x86_64-apple-darwin ;;
'Darwin arm64') system=aarch64-apple-darwin ;;
*) system= ;;
esac
checksum=$(checksum_for "$system")
not_for_here="wf.sh has no checksum of wf $version for this system, $here${system:+ ($system)}: it has those for $systems"

cache=${XDG_CACHE_HOME-}
case $cache in
/*) ;;
*)
  [ -n "${HOME-}" ] || fail "set HOME, since wf is kept in ~/.cache/wf"
  cache=$HOME/.cache
  ;;
esac
cache=$cache/wf
archive=wf-$version-$system
program=$cache/$archive-$checksum/wf

# A subshell, so that whatever ends it takes away what was fetched. The program is moved to
# its place whole, so another run sees all of it or nothing.
get() (
  [ -n "$checksum" ] || fail "$not_for_here"
  if command -v curl >/dev/null 2>&1; then
    fetch='curl -fsSL -o'
  elif command -v wget >/dev/null 2>&1; then
    fetch='wget -q -O'
  else
    fail "install curl or wget, since one of them has to fetch wf $version"
  fi
  if command -v sha256sum >/dev/null 2>&1; then
    sum=sha256sum
  elif command -v shasum >/dev/null 2>&1; then
    sum='shasum -a 256'
  else
    fail "install sha256sum or shasum, since one of them has to check wf $version"
  fi
  mkdir -p "$cache" && fetched=$(mktemp -d "$cache/.fetch.XXXXXX") || fail "cannot write in $cache"
  trap 'rm -rf "$fetched"' EXIT
  trap 'exit 1' HUP INT TERM
  url=$releases/v$version/$archive.tar.gz
  printf 'wf.sh: fetching %s\n' "$url" >&2
  $fetch "$fetched/archive" "$url" || fail "could not fetch $url, so nothing was installed"
  got=$($sum <"$fetched/archive")
  got=${got%% *}
  [ "$got" = "$checksum" ] ||
    fail "refused $url: its checksum is $got and wf.sh allows only $checksum, so nothing of it was unpacked or started"
  tar -xzf "$fetched/archive" -C "$fetched" &&
    mkdir -p "${program%/wf}" &&
    mv -f "$fetched/$archive/wf" "$program" ||
    fail "could not unpack wf $version into $cache"
)

@STAND_IN@
answer_in_the_servers_place() {
  tool=
  versions=
  text="This repository has a harness that gives a session its checks, jobs, guides and guards, and this session has none of them"
  if [ -n "$checksum" ]; then
    text="$text: the wf $version it runs on is not on this machine, and a server fetches nothing by itself. Ask the person first, then run \`sh wf.sh get\` at the top of the repository, which fetches it once and checks it. A session started after that gets the tools."
  else
    text="$text: $not_for_here. Tell the person, since \`sh wf.sh get\` can fetch nothing here."
  fi
  while IFS= read -r line || [ -n "$line" ]; do
    answer "$line"
  done
}

if [ ! -x "$program" ]; then
  case " $* " in
  *' --install '* | *' --help '* | *' -h '*) ;;
  ' mcp '*)
    answer_in_the_servers_place
    exit 0
    ;;
  esac
  get || exit 1
fi
if [ "${1-}" = get ]; then
  printf 'wf %s is at %s\n' "$version" "$program"
  exit 0
fi
exec "$program" "$@"
