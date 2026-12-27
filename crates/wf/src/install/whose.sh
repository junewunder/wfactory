# Whose code a checkout holds: `whose FOLDER` says own, or what else it is. A branch is a
# stranger's when it follows a remote other than the project's, by name or by address, or a
# ref that is no branch, as `gh pr checkout` leaves it. A detached commit is one when no
# branch of the project holds it. Whatever git cannot answer is a stranger's too.
project=@REMOTE@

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
  [ "$holds" != own ] || ls -t @OF_THIS@
  [ -n "$main" ] || return
  if [ "$main" = "$top" ]; then main_holds=$holds; else main_holds=$(whose "$main"); fi
  if [ "$main_holds" = own ]; then
    ls -t @OF_MAIN@
  else
    brings_no_copies "$main" || return
  fi
  ls -t "$main"/.wf/run/*/@BIN@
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
  printf '%s' "A person who trusts that code runs it on purpose, for one command, with: cargo run -q --release --target-dir $(in_quotes "$git_dir/@ON_PURPOSE@") --manifest-path $(in_quotes "$top/@MANIFEST@") --bin @BIN@ --"
  for word; do
    printf ' %s' "$(in_quotes "$word")"
  done
}
