#!/usr/bin/env bash
set -euo pipefail
S="$FAKE_GH_STATE"
O="$FAKE_GH_ORIGIN"
before="$S/before-${1:-}-${2:-}"
if [ -x "$before" ] && mv "$before" "$before.ran" 2>/dev/null; then
    "$before.ran" >&2
fi
exec 9>>"$S/lock"
flock 9
echo "$*" >> "$S/calls"
command="$1 $2"
shift 2

url() { echo "https://github.test/o/r/pull/$1"; }
branch_of() { cat "$S/pr/$1/branch"; }
head_of() { git --git-dir="$O" rev-parse --verify --quiet "refs/heads/$(branch_of "$1")" || true; }
mergeable_of() {
    if [ -f "$S/pr/$1/mergeable" ]; then cat "$S/pr/$1/mergeable"; return; fi
    if [ -f "$S/pr/$1/undecided" ]; then rm "$S/pr/$1/undecided"; echo UNKNOWN; return; fi
    if git --git-dir="$O" merge-tree --write-tree refs/heads/main "refs/heads/$(branch_of "$1")" >/dev/null 2>&1; then
        echo MERGEABLE
    else
        echo CONFLICTING
    fi
}
or_empty() { if [ -f "$1" ]; then cat "$1"; else echo '[]'; fi; }
checks_of() { if [ -f "$S/pr/$1/checks.$2" ]; then cat "$S/pr/$1/checks.$2"; else or_empty "$S/checks"; fi; }
flag() {
    name="$1"
    shift
    while [ $# -gt 0 ]; do
        if [ "$1" = "$name" ]; then echo "$2"; return; fi
        shift
    done
}
head_flag() { flag --head "$@"; }
number_of() { echo "${1##*/}"; }
now_iso() { if [ -f "$S/now" ]; then cat "$S/now"; else date -u +%Y-%m-%dT%H:%M:%SZ; fi; }
draft_of() { if [ -f "$S/pr/$1/draft" ]; then echo true; else echo false; fi; }

case "$command" in
"pr list")
    if [ -f "$S/empty-lists" ]; then
        echo '[]'
        exit 0
    fi
    branch=$(head_flag "$@")
    out=""
    for dir in "$S"/pr/*/; do
        [ -d "$dir" ] || continue
        n=$(basename "$dir")
        if [ "$(cat "$dir/branch")" != "$branch" ]; then continue; fi
        state=$(cat "$dir/state")
        wanted=$(flag --state "$@")
        if [ "${wanted:-open}" = open ] && [ "$state" != OPEN ]; then continue; fi
        if [ "$wanted" = closed ] && [ "$state" = OPEN ]; then continue; fi
        [ -n "$out" ] && out="$out,"
        out="$out{\"number\":$n,\"url\":\"$(url "$n")\",\"isDraft\":$(draft_of "$n"),\"createdAt\":\"$(cat "$dir/created" 2>/dev/null || now_iso)\"}"
    done
    echo "[$out]"
    ;;
"pr create")
    branch=$(head_flag "$@")
    git --git-dir="$O" rev-parse --verify --quiet "refs/heads/$branch" >/dev/null || {
        echo "pull request create failed: head branch $branch does not exist" >&2
        exit 1
    }
    for dir in "$S"/pr/*/; do
        [ -d "$dir" ] || continue
        if [ "$(cat "$dir/branch")" = "$branch" ] && [ "$(cat "$dir/state")" = OPEN ]; then
            echo "a pull request for branch \"$branch\" already exists" >&2
            exit 1
        fi
    done
    mkdir -p "$S/pr"
    n=$(( $(find "$S/pr" -mindepth 1 -maxdepth 1 -type d | wc -l) + 1 ))
    mkdir "$S/pr/$n"
    echo "$branch" > "$S/pr/$n/branch"
    echo OPEN > "$S/pr/$n/state"
    : > "$S/pr/$n/merge_commit"
    flag --body "$@" > "$S/pr/$n/body"
    now_iso > "$S/pr/$n/created"
    for arg in "$@"; do if [ "$arg" = --draft ]; then : > "$S/pr/$n/draft"; fi; done
    url "$n"
    ;;
"pr edit")
    n=$(number_of "$1")
    shift
    body=$(flag --body "$@")
    if [ -n "$body" ]; then printf '%s\n' "$body" > "$S/pr/$n/body"; fi
    ;;
"pr comment")
    n=$(number_of "$1")
    shift
    flag --body "$@" >> "$S/pr/$n/said"
    ;;
"pr ready")
    rm -f "$S/pr/$(number_of "$1")/draft"
    ;;
"api graphql")
    if [[ "$*" == *--cache* ]]; then cat "$S/listing"; else cat "$S/fresh"; fi ;;
"issue list")
    or_empty "$S/issues"
    ;;
"issue view")
    issue="$1"
    shift
    repo=$(flag --repo "$@")
    out=""
    for dir in "$S"/pr/*/; do
        [ -d "$dir" ] || continue
        n=$(basename "$dir")
        [ "$(cat "$dir/state")" = OPEN ] || continue
        if grep -qx "Closes $repo#$issue" "$dir/body" 2>/dev/null; then
            [ -n "$out" ] && out="$out,"
            out="$out{\"number\":$n,\"url\":\"$(url "$n")\"}"
        fi
    done
    state=OPEN
    if [ -f "$S/closed_issues" ] && grep -qx "$issue" "$S/closed_issues"; then state=CLOSED; fi
    if [ -f "$S/close_after_view_$issue" ]; then echo "$issue" >> "$S/closed_issues"; fi
    echo "{\"state\":\"$state\",\"closedByPullRequestsReferences\":[$out]}"
    ;;
"pr view")
    n=$(number_of "$1")
    d="$S/pr/$n"
    [ -d "$d" ] || { echo "no pull request $n" >&2; exit 1; }
    head=$(head_of "$n")
    if [ -f "$d/stale_head" ]; then head=$(cat "$d/stale_head"); rm "$d/stale_head"; fi
    merged=$(cat "$d/merge_commit")
    if [ -n "$merged" ]; then merge_json="{\"oid\":\"$merged\"}"; else merge_json=null; fi
    printf '{"number":%s,"url":"%s","state":"%s","mergeCommit":%s,"headRefOid":"%s","mergeable":"%s","statusCheckRollup":%s,"reviews":%s,"comments":%s,"headRefName":"%s","createdAt":"%s","isDraft":%s}\n' \
        "$n" "$(url "$n")" "$(cat "$d/state")" "$merge_json" "$head" "$(mergeable_of "$n")" \
        "$(checks_of "$n" "$head")" "$(or_empty "$d/reviews")" "$(or_empty "$d/comments")" \
        "$(cat "$d/branch")" "$(cat "$d/created" 2>/dev/null || now_iso)" "$(draft_of "$n")"
    ;;
"pr merge")
    n="$1"
    shift
    d="$S/pr/$n"
    how=--squash
    match=""
    while [ $# -gt 0 ]; do
        case "$1" in
            --squash|--merge|--rebase) how="$1"; shift ;;
            --match-head-commit) match="$2"; shift 2 ;;
            *) shift ;;
        esac
    done
    [ "$(cat "$d/state")" = OPEN ] || { echo "pull request $n is not open" >&2; exit 1; }
    [ -f "$d/draft" ] && { echo "Pull request #$n is still a draft" >&2; exit 1; }
    head=$(head_of "$n")
    if [ -f "$d/stale_head" ]; then head=$(cat "$d/stale_head"); fi
    if [ -n "$match" ] && [ "$match" != "$head" ]; then
        echo "the head of pull request $n moved" >&2
        exit 1
    fi
    if [ -f "$S/refuse_merge" ]; then cat "$S/refuse_merge" >&2; exit 1; fi
    undecided=$(cat "$S/undecided_merges" 2>/dev/null || echo 0)
    if [ "$undecided" -gt 0 ]; then
        echo $((undecided - 1)) > "$S/undecided_merges"
        : > "$d/undecided"
        echo "GraphQL: Pull Request is not mergeable (mergePullRequest)" >&2
        exit 1
    fi
    if [ "$(mergeable_of "$n")" = CONFLICTING ]; then
        echo "X Pull request #$n is not mergeable: the merge commit cannot be cleanly created." >&2
        exit 1
    fi
    if [ -f "$S/queue_merge" ]; then rm "$S/queue_merge"; echo queued > "$d/queued"; exit 0; fi
    work=$(mktemp -d)
    git clone -q "$O" "$work/clone"
    cd "$work/clone"
    git config user.name gh
    git config user.email gh@test
    git config commit.gpgsign false
    branch=$(branch_of "$n")
    if [ "$how" = --squash ]; then
        git merge -q --squash "origin/$branch" >/dev/null
        git commit -q -m "squashed pull request $n"
    else
        git merge -q --no-ff -m "merge pull request $n" "origin/$branch"
    fi
    git push -q origin HEAD:main
    git rev-parse HEAD > "$d/merge_commit"
    echo MERGED > "$d/state"
    cd /
    rm -rf "$work"
    ;;
"pr close")
    if [ -f "$S/refuse_close" ]; then cat "$S/refuse_close" >&2; exit 1; fi
    echo CLOSED > "$S/pr/$(number_of "$1")/state"
    ;;
"run view")
    if [ -f "$S/refuse-log" ]; then cat "$S/refuse-log" >&2; exit 1; fi
    if [ -f "$S/log" ]; then cat "$S/log"; fi
    ;;
"api repos/{owner}/{repo}/pulls/"*/comments*)
    if [ -f "$S/refuse-inline" ]; then cat "$S/refuse-inline" >&2; exit 1; fi
    if [ -f "$S/inline" ]; then cat "$S/inline"; fi
    ;;
"api repos/{owner}/{repo}/pulls/"*)
    n=$(number_of "$command")
    case "$(cat "$S/pr/$n/state")" in
        OPEN) echo '{"state":"open","merged":false}' ;;
        CLOSED) echo '{"state":"closed","merged":false}' ;;
        MERGED) echo '{"state":"closed","merged":true}' ;;
        *) exit 1 ;;
    esac
    ;;
"api rate_limit")
    echo '{}'
    ;;
*)
    echo "the fake gh does not know $command" >&2
    exit 2
    ;;
esac
