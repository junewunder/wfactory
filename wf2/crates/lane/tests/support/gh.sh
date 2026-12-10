#!/usr/bin/env bash
set -euo pipefail
S="$FAKE_GH_STATE"
O="$FAKE_GH_ORIGIN"
echo "$*" >> "$S/calls"
command="$1 $2"
shift 2

url() { echo "https://github.test/o/r/pull/$1"; }
branch_of() { cat "$S/pr/$1/branch"; }
head_of() { git --git-dir="$O" rev-parse --verify --quiet "refs/heads/$(branch_of "$1")" || true; }
mergeable_of() {
    if git --git-dir="$O" merge-tree --write-tree refs/heads/main "refs/heads/$(branch_of "$1")" >/dev/null 2>&1; then
        echo MERGEABLE
    else
        echo CONFLICTING
    fi
}
or_empty() { if [ -f "$1" ]; then cat "$1"; else echo '[]'; fi; }
checks_of() { if [ -f "$S/pr/$1/checks.$2" ]; then cat "$S/pr/$1/checks.$2"; else or_empty "$S/checks"; fi; }
head_flag() {
    while [ $# -gt 0 ]; do
        case "$1" in
            --head) echo "$2"; return ;;
            *) shift ;;
        esac
    done
}

case "$command" in
"pr list")
    branch=$(head_flag "$@")
    out=""
    for dir in "$S"/pr/*/; do
        [ -d "$dir" ] || continue
        n=$(basename "$dir")
        if [ "$(cat "$dir/branch")" = "$branch" ] && [ "$(cat "$dir/state")" = OPEN ]; then
            out="{\"number\":$n,\"url\":\"$(url "$n")\"}"
        fi
    done
    echo "[$out]"
    ;;
"pr create")
    branch=$(head_flag "$@")
    mkdir -p "$S/pr"
    n=$(( $(find "$S/pr" -mindepth 1 -maxdepth 1 -type d | wc -l) + 1 ))
    mkdir "$S/pr/$n"
    echo "$branch" > "$S/pr/$n/branch"
    echo OPEN > "$S/pr/$n/state"
    : > "$S/pr/$n/merge_commit"
    url "$n"
    ;;
"pr view")
    n="$1"
    d="$S/pr/$n"
    [ -d "$d" ] || { echo "no pull request $n" >&2; exit 1; }
    head=$(head_of "$n")
    merged=$(cat "$d/merge_commit")
    if [ -n "$merged" ]; then merge_json="{\"oid\":\"$merged\"}"; else merge_json=null; fi
    printf '{"number":%s,"url":"%s","state":"%s","mergeCommit":%s,"headRefOid":"%s","mergeable":"%s","statusCheckRollup":%s,"reviews":%s,"comments":%s}\n' \
        "$n" "$(url "$n")" "$(cat "$d/state")" "$merge_json" "$head" "$(mergeable_of "$n")" \
        "$(checks_of "$n" "$head")" "$(or_empty "$d/reviews")" "$(or_empty "$d/comments")"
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
    head=$(head_of "$n")
    if [ -n "$match" ] && [ "$match" != "$head" ]; then
        echo "the head of pull request $n moved" >&2
        exit 1
    fi
    if [ -f "$S/refuse_merge" ]; then cat "$S/refuse_merge" >&2; exit 1; fi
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
    echo CLOSED > "$S/pr/$1/state"
    ;;
"run view")
    if [ -f "$S/log" ]; then cat "$S/log"; fi
    ;;
"api "*)
    if [ -f "$S/inline" ]; then cat "$S/inline"; fi
    ;;
*)
    echo "the fake gh does not know $command" >&2
    exit 2
    ;;
esac
