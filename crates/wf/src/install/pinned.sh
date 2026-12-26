#!/bin/sh
@MARK@
# `sh wf.sh COMMAND` runs the wf this repository pins. The first run on a machine fetches it,
# and `sh wf.sh get` does that and nothing else. WF_RELEASES can name an https: or file: mirror.
# Use `sh wf.sh get FILE` for a copy brought by hand. An archive is unpacked only when it has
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

cannot_fetch() {
  fail "$1, so nothing was installed.
For GitHub, unset WF_RELEASES and retry sh $0 get (curl uses HTTPS_PROXY and NO_PROXY).
For a mirror, set WF_RELEASES to an https: or file: address.
To install offline, copy $archive.tar.gz and run sh $0 get $archive.tar.gz"
}

mirror_folder() {
  case $1 in
  'file:///'*) folder=${1#'file://'} ;;
  'file://localhost/'*) folder=${1#'file://localhost'} ;;
  'file://'*) return 1 ;;
  *) folder=${1#file:} ;;
  esac
  LC_ALL=C FOLDER=$folder awk '
    function digit(c) { return index("0123456789ABCDEF", toupper(c)) - 1 }
    BEGIN {
      path = ENVIRON["FOLDER"]
      while (match(path, /%[0-9a-fA-F][0-9a-fA-F]/)) {
        byte = 16 * digit(substr(path, RSTART + 1, 1)) + digit(substr(path, RSTART + 2, 1))
        if (!byte) exit 1
        printf "%s%c", substr(path, 1, RSTART - 1), byte
        path = substr(path, RSTART + 3)
      }
      print path
    }'
}

# A client can start its connect timeout over for each address or redirect. Give them
# one deadline until the first bytes arrive, then leave stalled reads to the client.
download() {
  "$@" "$fetched/archive" "$from" &
  client=$!
  (
    # Cancellation can arrive as soon as sleep starts. Until then $! can still be the client.
    trap 'if [ "$!" != "$client" ]; then kill "$!"; wait "$!"; fi; exit' TERM
    sleep 16 &
    wait "$!"
    [ -s "$fetched/archive" ] || kill "$client"
    : >"$fetched/elapsed"
  ) </dev/null >/dev/null 2>&1 &
  deadline=$!
  trap 'kill "$client"; cancel_deadline; exit 1' HUP INT TERM
  wait "$client" 2>/dev/null
  result=$?
  trap 'exit 1' HUP INT TERM
  cancel_deadline
  return "$result"
}

cancel_deadline() {
  [ -f "$fetched/elapsed" ] || kill "$deadline" 2>/dev/null
  wait "$deadline" 2>/dev/null
}

# A subshell, so that whatever ends it takes away what was fetched. The program is moved to
# its place whole, so another run sees all of it or nothing.
get() (
  [ -n "$checksum" ] || fail "$not_for_here"
  fetch=
  if [ "$#" = 1 ]; then
    from=$1
  else
    case ${WF_RELEASES-} in
    '') ;;
    'https://'?* | file:/*) releases=$WF_RELEASES ;;
    *) fail "set WF_RELEASES to an https: or file: address" ;;
    esac
    case $releases in
    file:/*)
      folder=$(mirror_folder "$releases") || fail "use a file: address on this machine for WF_RELEASES"
      from=${folder%/}/v$version/$archive.tar.gz
      [ -f "$from" ] || from=${folder%/}/$archive.tar.gz
      ;;
    *)
      from=${releases%/}/v$version/$archive.tar.gz
      if command -v curl >/dev/null 2>&1; then
        fetch='curl -fgsSL --retry 0 --connect-timeout 8 --speed-limit 1 --speed-time 8 --no-buffer -o'
      elif command -v wget >/dev/null 2>&1; then
        fetch='wget -q -T 5 -t 1 -O'
        export https_proxy="${https_proxy:-${HTTPS_PROXY:-${all_proxy:-${ALL_PROXY-}}}}"
        export no_proxy="${no_proxy:-${NO_PROXY-}}"
      else
        cannot_fetch "install curl or wget to fetch wf $version"
      fi
      ;;
    esac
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
  if [ -n "$fetch" ]; then
    printf 'wf.sh: fetching %s\n' "$from" >&2
    download $fetch || cannot_fetch "could not fetch $from"
  else
    [ -f "$from" ] && cat <"$from" >"$fetched/archive" ||
      cannot_fetch "could not read $from"
  fi
  got=$($sum <"$fetched/archive") || fail "could not check the checksum of $archive.tar.gz"
  got=${got%% *}
  [ "$got" = "$checksum" ] ||
    fail "refused $from: its checksum is $got and wf.sh expects $archive.tar.gz with checksum $checksum, so nothing of it was unpacked or started"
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

if [ "${1-}" = get ] && [ "$#" -gt 1 ]; then
  [ "$#" = 2 ] || fail "usage: sh $0 get [FILE]"
  get "$2" || exit 1
elif [ ! -x "$program" ]; then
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
