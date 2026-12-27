#!/bin/sh
# a wf factory's MCP launcher, written by its mcp --install: wfactory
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
top=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd) && cd "$top" || exit 1
kept=$(git rev-parse --path-format=absolute --git-dir)/wf-build
mine=$kept/$$
IFS='
'

# Whose code a checkout holds: `whose FOLDER` says own, or what else it is. A branch is a
# stranger's when it follows a remote other than the project's, by name or by address, or a
# ref that is no branch, as `gh pr checkout` leaves it. A detached commit is one when no
# branch of the project holds it. Whatever git cannot answer is a stranger's too.
project=origin

is_the_projects() {
  address=$(git ls-remote --get-url -- "$1") && [ -n "$address" ] &&
    [ "$address" = "$(git ls-remote --get-url -- "$project")" ]
}

from_pull_request() {
  case $1 in
  *refs/pull/[0-9]*)
    number=${1#*refs/pull/}
    echo "pull request ${number%%[!0-9]*}"
    ;;
  *) return 1 ;;
  esac
}

whose_branch() {
  merges=$(git config --get-all "branch.$1.merge") || [ $? -eq 1 ] || return
  remote=$(git config --get "branch.$1.remote") || [ $? -eq 1 ] || return
  for merge in $merges; do
    case $merge in
    refs/heads/*) ;;
    *) from_pull_request "$merge" || echo "$merge of $remote" && return ;;
    esac
  done
  case $remote in
  '' | .) echo own && return ;;
  esac
  is_the_projects "$remote" && echo own && return
  if git config --get "remote.$remote.url" >/dev/null; then
    echo "the branch ${merges#refs/heads/} of the remote $remote (the project's is $project)"
    return
  fi
  case $remote in
  *://*@*) remote=${remote%%://*}://${remote#*@} ;;
  esac
  fetched=$(git log -g -1 --grep-reflog='refs/pull/[0-9]' --format=%gs "refs/heads/$1" --)
  if request=$(from_pull_request "$fetched"); then
    echo "$request, from $remote"
  else
    echo "the pull request from ${merges#refs/heads/} of $remote"
  fi
}

is_a_fetched_branch() {
  is_one=1
  for line in $(git config --get-regexp '^remote\..*\.fetch$'); do
    spec=${line#* }
    spec=${spec#+}
    case $1 in
    ${spec#*:})
      case $spec in
      refs/heads/*) ;;
      *) return 1 ;;
      esac
      name=${line%% *}
      name=${name#remote.}
      is_the_projects "${name%.fetch}" || return 1
      is_one=0
      ;;
    esac
  done
  return $is_one
}

whose_commit() {
  commit=$(git rev-parse --verify HEAD) || return
  holding=$(git for-each-ref --contains "$commit" --format='%(refname)' refs/heads refs/remotes) || return
  for ref in $holding; do
    case $ref in
    refs/heads/*) [ "$(whose_branch "${ref#refs/heads/}")" = own ] ;;
    *) is_a_fetched_branch "$ref" ;;
    esac && echo own && return
  done
  while read -r line; do
    case $line in
    "$commit"*) request=$(from_pull_request "$line") && echo "$request" && return ;;
    esac
  done <"$(git rev-parse --git-path FETCH_HEAD)"
  echo "commit $commit, which no branch of the project holds"
}

look_whose() (
  set -f
  IFS='
'
  cd "$1" && at_the_top=$(git rev-parse --show-prefix --show-toplevel) || exit
  case $at_the_top in
  "$IFS"/*) ;;
  *) exit ;;
  esac
  at=$(git symbolic-ref -q HEAD)
  case $?:$at in
  0:refs/heads/*) whose_branch "${at#refs/heads/}" ;;
  1:) whose_commit ;;
  esac
)

whose() {
  said=$(look_whose "$1" 2>/dev/null)
  printf '%s\n' "${said:-code git cannot read}"
}

main_checkout() {
  common=$(git -C "$top" rev-parse --path-format=absolute --git-common-dir 2>/dev/null) || return
  if [ -f "$top/.git" ] && [ "$(git -C "$top" rev-parse --absolute-git-dir)" = "$common" ]; then
    printf '%s\n' "$top"
  else
    (CDPATH= cd -- "$common/.." && pwd)
  fi
}

# A branch can bring files that git ignores elsewhere, a run's copy among them.
brings_no_copies() {
  tracked=$(git -C "$1" ls-files -- ':(icase).wf' 2>/dev/null) && [ -z "$tracked" ]
}

# The builds that may start in $top, which holds the code $holds says, the first to try first.
builds_to_start() {
  [ "$holds" != own ] || ls -t "$top"/target/release/wfactory "$top"/crates/harness/target/release/wfactory
  [ -n "$main" ] || return
  if [ "$main" = "$top" ]; then main_holds=$holds; else main_holds=$(whose "$main"); fi
  if [ "$main_holds" = own ]; then
    ls -t "$main"/target/release/wfactory "$main"/crates/harness/target/release/wfactory
  else
    brings_no_copies "$main" || return
  fi
  ls -t "$main"/.wf/run/*/wfactory
} 2>/dev/null

in_quotes() {
  case $1 in
  '' | *[!A-Za-z0-9_./:=,-]*) ;;
  *) printf '%s' "$1" && return ;;
  esac
  rest=$1
  printf "'"
  while :; do
    case $rest in
    *\'*) printf "%s'\\\\''" "${rest%%\'*}" && rest=${rest#*\'} ;;
    *) printf "%s'" "$rest" && return ;;
    esac
  done
}

# The build goes where nothing looks for one, so nothing starts it again by itself.
how_to_run_it() {
  if ! git_dir=$(git -C "$top" rev-parse --path-format=absolute --git-dir 2>/dev/null); then
    printf '%s' "Run git status in $top to see why git cannot read it, and mend that first."
    return
  fi
  printf '%s' "A person who trusts that code runs it on purpose, for one command, with: cargo run -q --release --target-dir $(in_quotes "$git_dir/wf-build/on-purpose") --manifest-path $(in_quotes "$top/crates/harness/Cargo.toml") --bin wfactory --"
  for word; do
    printf ' %s' "$(in_quotes "$word")"
  done
}

own_builds() {
  ls -t "$top"/target/release/wfactory "$top"/crates/harness/target/release/wfactory 2>/dev/null
}

# A build that finds no state to open will make one.
no_state_is_there_yet() {
  [ $? -eq 4 ]
}

opens_the_state() {
  WF_ANSWERS_ITSELF=1 "$1" job list </dev/null >/dev/null 2>&1 || no_state_is_there_yet
}

build() {
  for built in $(own_builds); do
    opens_the_state "$built" && echo built >"$kept/outcome" && return
  done
  if {
    export CARGO_TERM_COLOR=never
    cargo build --release --manifest-path crates/harness/Cargo.toml --bin wfactory -q &&
      { WF_ANSWERS_ITSELF=1 cargo run -q --release --manifest-path crates/harness/Cargo.toml --bin wfactory -- job list >/dev/null || no_state_is_there_yet; }
  } </dev/null >"$kept/log" 2>&1 9>&-; then
    echo built >"$kept/outcome"
  else
    { echo build_failed && awk 'NF { last = $0 } END { print substr(last, 1, 1000) }' "$kept/log"; } >"$kept/outcome"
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
  'building built') state=ready ;;
  'building build_failed') state=failed ;;
  'building toolchain_missing') state=no_toolchain ;;
  'building code_is_a_strangers') state=withheld ;;
  'building client_closed') state=closed ;;
  'failed build_asked_again') state=building ;;
  'failed code_is_a_strangers') state=withheld ;;
  'failed client_closed') state=closed ;;
  'no_toolchain client_closed') state=closed ;;
  'withheld client_closed') state=closed ;;
  'ready server_takes_over') state=handed_over ;;
  'ready code_is_a_strangers') state=withheld ;;
  'ready client_closed') state=closed ;;
  *) echo "stand_in: cannot $1 while $state" >&2 && exit 70 ;;
  esac
}

# The lock is held by the build alone, so it is free again however the build ends.
start_build() {
  rm -f "$mine"
  mkdir -p "$kept"
  exec 9>>"$kept/lock"
  if flock -w 0.2 9; then
    rm -f "$kept/outcome"
    setsid sh "$top/crates/harness/mcp.sh" build </dev/null >/dev/null 2>&1 &
  fi
  exec 9>&-
}

tell_when_built() {
  (
    exec 9>>"$kept/lock"
    flock -s 9 >/dev/null
    cp "$kept/outcome" "$mine.new" ||
      printf 'build_failed\nthe build was stopped before it ended\n' >"$mine.new"
    mv "$mine.new" "$mine"
    exec 9>&-
    kill -0 $$ || { rm -f "$mine" && exit; }
    printf '%s\n' '{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}'
  ) </dev/null 2>/dev/null &
  telling=$!
}

hear_the_build() {
  [ "$state" = building ] && [ -f "$mine" ] || return 0
  { read -r how && read -r why; } <"$mine"
  on "$how"
}

# The branch can change under a session that waits.
look_again_whose() {
  case $state in
  building | failed | ready)
    holds=$(whose "$top")
    [ "$holds" = own ] || on code_is_a_strangers
    ;;
  esac
}

hand_over() {
  printf '%s\n' "$1" >"$mine"
  on server_takes_over
  for built in $(own_builds); do
    opens_the_state "$built" && exec "$built" mcp --handed-over "$mine"
  done
  exec cargo run -q --release --manifest-path crates/harness/Cargo.toml --bin wfactory -- mcp --handed-over "$mine"
}

# Answers one line of a client in the server's place, whatever the reason no server runs.
# The caller sets what it says:
#   text      why there is no server and what to do, at most three sentences
#   tool      the one tool it offers, or nothing; a call of it ends this with status 3
#   versions  the protocol versions of the server that takes the connection over, or
#             nothing when none does: then the client's own version is as good as any
answer() {
  printf '%s\n' "$1" | LC_ALL=C TEXT=$text TOOL=$tool VERSIONS=$versions awk '
    function quoted(text) {
      gsub(/[^ -~]/, "?", text)
      gsub(/["\\]/, "\\\\&", text)
      return "\"" text "\""
    }
    function said(text, refused) {
      return "{\"content\":[{\"type\":\"text\",\"text\":" quoted(text) "}],\"isError\":" refused "}"
    }
    {
      rest = $0
      while (match(rest, /"([^"\\]|\\.)*"|[][{}:,]|[^][{}:," \t\r]+/)) {
        token = substr(rest, RSTART, RLENGTH)
        rest = substr(rest, RSTART + RLENGTH)
        if (token == "{" || token == "[") { depth++; key = "" }
        else if (token == "}" || token == "]") depth--
        else if (token == ":") key = last
        else if (token == ",") key = ""
        else {
          if (key != "" && !((depth, key) in held)) held[depth, key] = token
          last = token
          key = ""
        }
      }
      id = held[1, "\"id\""]
      method = held[1, "\"method\""]
      if (id !~ /^("|-?[0-9]|null$)/) exit

      text = ENVIRON["TEXT"]
      tool = ENVIRON["TOOL"]
      versions = ENVIRON["VERSIONS"]
      if (method == "\"initialize\"") {
        asked = held[2, "\"protocolVersion\""]
        spoken = asked ~ /^"/ && (versions == "" || index(versions, asked))
        version = spoken ? asked : "\"2025-11-25\""
        result = "{\"protocolVersion\":" version ",\"capabilities\":{\"tools\":{\"listChanged\":true}},\"serverInfo\":{\"name\":\"wfactory\",\"version\":\"stand-in\"},\"instructions\":" quoted(text) "}"
      } else if (method == "\"ping\"") result = "{}"
      else if (method == "\"tools/list\"") {
        tools = tool == "" ? "" : "{\"name\":" quoted(tool) ",\"description\":" quoted(text) ",\"inputSchema\":{\"type\":\"object\",\"properties\":{},\"additionalProperties\":false}}"
        result = "{\"tools\":[" tools "]}"
      } else if (method == "\"tools/call\"") {
        again = tool != "" && held[2, "\"name\""] == quoted(tool)
        result = again ? said("The build has started again. The tools come to this session when it is done.", "false") : said("Nothing was done. " text, "true")
      }
      if (result != "") print "{\"jsonrpc\":\"2.0\",\"id\":" id ",\"result\":" result "}"
      else print "{\"jsonrpc\":\"2.0\",\"id\":" id ",\"error\":{\"code\":-32601,\"message\":" quoted("no such method here: until the harness runs, this answers initialize, ping, tools/list and tools/call") "}}"
      exit (again ? 3 : 0)
    }'
}

say_where_it_stands() {
  tool=
  versions='"2025-11-25" "2025-06-18" "2025-03-26" "2024-11-05"'
  case $state in
  no_toolchain)
    versions=
    text="This repository has a harness, wfactory, that gives a session its checks, jobs, guides and guards, and this session has none of them: it is a Rust program, this machine has no build of it that runs, and there is no cargo on the PATH to build one. Ask the person first, then install a Rust toolchain with \`curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y\`, or put ~/.cargo/bin on the PATH if cargo is already there. A session started after that, from an app that has the new PATH, builds the harness and gets its tools."
    ;;
  withheld)
    versions=
    text="This session has none of the tools of the harness, wfactory: $top holds $holds, which is not the project's own code, so its harness was neither built nor started. A session gets the tools here once the main checkout is on a branch of the project and has a build, with this code in a worktree of its own. $(how_to_run_it status)"
    ;;
  failed)
    tool=build_harness
    text="The harness of wfactory could not be built, so this session has none of its tools. The last line of the error is: $why. The whole output is in $kept/log. Run \`cargo build --release --manifest-path crates/harness/Cargo.toml --bin wfactory\` in $top to see it fail, mend what it says, then call build_harness: it builds once more, and the tools come to this session when that is done."
    ;;
  *)
    text="The harness of wfactory is being built, which can take minutes, and this session has none of its tools until then. They come to this session by themselves when the build is done, and the first answer of one says what this session has to know. Work that needs none of them can start now."
    ;;
  esac
}

state=building
why=
telling=
look_again_whose
if [ "$state" = withheld ]; then
  :
elif command -v cargo >/dev/null 2>&1; then
  start_build
else
  on toolchain_missing
fi
while IFS= read -r line || [ -n "$line" ]; do
  hear_the_build
  look_again_whose
  [ "$state" = ready ] && hand_over "$line"
  say_where_it_stands
  answer "$line"
  if [ $? -eq 3 ]; then
    on build_asked_again
    start_build
    telling=
  fi
  [ "$state" != building ] || [ -n "$telling" ] || tell_when_built
done
on client_closed
[ -z "$telling" ] || kill "$telling" 2>/dev/null
[ "$kept" = /wf-build ] || rm -f "$mine" "$mine.new"
