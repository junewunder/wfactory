#!/bin/sh
# a wf factory's hook launcher, written by its mcp --install: wfactory
# Answers an agent app's hook with a build that is there and never builds one: in a lane's
# session the run's own program, else this checkout's release build unless it holds a
# stranger's code, else the main checkout's, else a run's copy, passing over any from before
# the hook command. A build that cannot open the state hands over to the open run's, or passes
# before it reads the input. When none is left, the first that passed answers after all, without
# the state, and tells the session so. Whatever fails, it refuses nothing and exits 0, since an
# app takes an exit status of 2 as a refusal, and Copilot CLI takes any other than 0 as one. With
# nothing to say it prints nothing, or {} to Codex, whose stop hook must print JSON. Codex asks
# the person again whenever the command that starts this file changes, and not when this file
# does, so what may change belongs here.
exec 2>/dev/null
app=$1
said=
answers() {
  said=$("$1" hook "$app")
  ended=$?
  [ $ended -eq 0 ] || said=
  return $ended
}
say_and_end() {
  [ -n "$said" ] || [ "$app" != codex ] || said='{}'
  [ -z "$said" ] || printf '%s\n' "$said"
  cat >/dev/null
  exit 0
}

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

top=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd) && cd "$top" || say_and_end
if [ -n "$WF_SUBMIT" ]; then
  answers "$(eval "set -- $WF_SUBMIT" && printf '%s' "$1")"
else
  holds=$(whose "$top")
  main=$(main_checkout)
  IFS='
'
  first=
  export WF_HOOK_MAY_PASS=1
  for built in $(builds_to_start); do
    answers "$built" && say_and_end
    [ $ended -ne 76 ] || first=${first:-$built}
  done
  unset WF_HOOK_MAY_PASS
  [ -z "$first" ] || answers "$first"
fi
say_and_end
