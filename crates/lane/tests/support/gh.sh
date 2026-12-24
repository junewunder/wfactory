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
if [ "$1" = api ] && [ "$2" = --silent ]; then
    shift 2
    if [ "$1" = -X ]; then shift 2; fi
    set -- api "$@"
fi
command="$1 $2"
shift 2

url() { if [ -f "$S/pr/$1/repository" ]; then echo "https://github.test/$(<"$S/pr/$1/repository")/pull/$1"; else echo "https://github.test/o/r/pull/$1"; fi; }
branch_of() { echo "$(<"$S/pr/$1/branch")"; }
read_line() { REPLY=""; read -r REPLY < "$1" || true; }
read_commit_at() { if [ -f "$O/$1" ]; then read_line "$O/$1"; else REPLY=$(git --git-dir="$O" rev-parse --verify --quiet "$1"); fi; }
commit_at() { read_commit_at "$1" && echo "$REPLY"; }
read_head_of() {
    if [ -s "$S/pr/$1/fork" ]; then read_line "$S/pr/$1/fork"; return; fi
    read_line "$S/pr/$1/branch"
    read_commit_at "refs/heads/$REPLY" || REPLY=""
}
head_of() { read_head_of "$1"; echo "$REPLY"; }
mergeable_of() {
    if [ -f "$S/pr/$1/mergeable" ]; then cat "$S/pr/$1/mergeable"; return; fi
    if [ -f "$S/pr/$1/undecided" ]; then rm "$S/pr/$1/undecided"; echo UNKNOWN; return; fi
    main=$(commit_at refs/heads/main)
    branch=$(commit_at "refs/heads/$(branch_of "$1")") || { echo CONFLICTING; return; }
    known="$S/known/$main.$branch"
    if [ ! -f "$known" ]; then
        mkdir -p "$S/known"
        if git --git-dir="$O" merge-tree --write-tree "$main" "$branch" >/dev/null 2>&1; then
            echo MERGEABLE > "$known"
        else
            echo CONFLICTING > "$known"
        fi
    fi
    read_line "$known"
    echo "$REPLY"
}
or_empty() { if [ -f "$1" ]; then echo "$(<"$1")"; else echo '[]'; fi; }
is_held() {
    [ -d "$S/held" ] || return 1
    for together in "$S"/held/*; do
        [ -f "$together" ] || continue
        grep -qxF "$(branch_of "$1")" "$together" || continue
        green=0
        for dir in "$S"/pr/*/; do
            grep -qxFf "$together" "$dir/branch" || continue
            if grep -qs '"state":"SUCCESS"' "$S/statuses/$(head_of "$(basename "$dir")")"/*; then green=$((green + 1)); fi
        done
        if [ "$green" -lt "$(wc -l < "$together")" ]; then return 0; fi
        rm "$together"
    done
    return 1
}
checks_of() {
    if is_held "$1"; then echo '[]'; return; fi
    checks='[]'
    for said in "$S/pr/$1/checks.$2" "$S/checks"; do
        if [ -f "$said" ]; then checks=$(<"$said"); break; fi
    done
    checks="${checks#[}"
    checks="${checks%]}"
    for status in "$S/statuses/$2"/*; do
        [ -f "$status" ] || continue
        read_line "$status"
        checks="${checks:+$checks,}$REPLY"
    done
    echo "[$checks]"
}
notice_pushed_merges() {
    [ -f "$S/notices-pushed-merges" ] || return 0
    read_commit_at refs/heads/main
    looked_at="$REPLY"
    open=()
    for dir in "$S"/pr/*/; do
        [ -d "$dir" ] || continue
        read_line "$dir/state"
        [ "$REPLY" = OPEN ] || continue
        n="${dir%/}"
        read_head_of "${n##*/}"
        [ -n "$REPLY" ] || continue
        open+=("$REPLY $dir")
        looked_at="$looked_at $REPLY"
    done
    [ "${#open[@]}" -gt 0 ] || return 0
    if [ -f "$S/known/looked-at" ]; then
        read_line "$S/known/looked-at"
        [ "$REPLY" != "$looked_at" ] || return 0
    fi
    merges=$(git --git-dir="$O" rev-list --merges --parents refs/heads/main)
    for one in "${open[@]}"; do
        head="${one%% *}"
        dir="${one#* }"
        case "$merges" in *"$head"*) ;; *) continue ;; esac
        merge=$(echo "$merges" | awk -v head="$head" '$3 == head { print $1 }' | tail -n 1)
        [ -n "$merge" ] || continue
        echo "$merge" > "$dir/merge_commit"
        echo MERGED > "$dir/state"
    done
    mkdir -p "$S/known"
    echo "$looked_at" > "$S/known/looked-at"
}
value_of() {
    name="$1"
    shift
    for arg in "$@"; do
        case "$arg" in "$name="*) printf '%s' "${arg#*=}"; return ;; esac
    done
}
flag() {
    name="$1"
    shift
    while [ $# -gt 0 ]; do
        if [ "$1" = "$name" ]; then echo "$2"; return; fi
        shift
    done
}
viewer() { if [ -f "$S/viewer" ]; then cat "$S/viewer"; else echo '{"login":"keeper","__typename":"User"}'; fi; }
json_string() {
    text="${1//\\/\\\\}"
    text="${text//\"/\\\"}"
    text="${text//$'\n'/\\n}"
    printf '"%s"' "${text//$'\t'/\\t}"
}
head_flag() { flag --head "$@"; }
number_of() { echo "${1##*/}"; }
now_iso() { if [ -f "$S/now" ]; then echo "$(<"$S/now")"; else date -u +%Y-%m-%dT%H:%M:%SZ; fi; }
text_of() { if [ -f "$1" ]; then echo "$(<"$1")"; fi; }
text_or() { if [ -f "$2" ]; then echo "$(<"$2")"; else echo "$1"; fi; }
created_of() { if [ -f "$S/pr/$1/created" ]; then text_of "$S/pr/$1/created"; else now_iso; fi; }
draft_of() { if [ -f "$S/pr/$1/draft" ]; then echo true; else echo false; fi; }
fork_of() { if [ -f "$S/pr/$1/fork" ]; then echo true; else echo false; fi; }
merge_of() { if [ -s "$S/pr/$1/merge_commit" ]; then echo "{\"oid\":\"$(<"$S/pr/$1/merge_commit")\"}"; else echo null; fi; }
closed_of() { if [ -f "$S/pr/$1/closed" ]; then echo "\"$(<"$S/pr/$1/closed")\""; else echo null; fi; }
list_open() {
    out=""
    for dir in "$S"/pr/*/; do
        [ -d "$dir" ] || continue
        read_line "$dir/state"
        [ "$REPLY" = OPEN ] || continue
        n="${dir%/}"
        n="${n##*/}"
        if is_held "$n"; then continue; fi
        read_head_of "$n"
        head="$REPLY"
        read_line "$dir/title"
        title="$REPLY"
        read_line "$dir/branch"
        draft=false
        if [ -f "$dir/draft" ]; then draft=true; fi
        fork=false
        if [ -f "$dir/fork" ]; then fork=true; fi
        out="${out:+$out,}{\"number\":$n,\"url\":\"$(url "$n")\",\"title\":\"$title\",\"state\":\"OPEN\",\"isDraft\":$draft,\"isCrossRepository\":$fork,\"headRefName\":\"$REPLY\",\"headRefOid\":\"$head\",\"mergeable\":\"$(mergeable_of "$n")\",\"statusCheckRollup\":$(checks_of "$n" "$head"),\"reviews\":$(or_empty "$dir/reviews")}"
    done
    echo "[$out]"
}

notice_pushed_merges
case "$command" in
"pr list")
    if [ -f "$S/empty-lists" ]; then
        echo '[]'
        exit 0
    fi
    branch=$(head_flag "$@")
    if [ -z "$branch" ]; then
        list_open
        exit 0
    fi
    out=""
    for dir in $(ls -d "$S"/pr/*/ 2>/dev/null | sort -rV); do
        n="${dir%/}"
        n="${n##*/}"
        if [ "$(<"$dir/branch")" != "$branch" ]; then continue; fi
        state=$(<"$dir/state")
        wanted=$(flag --state "$@")
        if [ "${wanted:-open}" = open ] && [ "$state" != OPEN ]; then continue; fi
        if [ "$wanted" = closed ] && [ "$state" = OPEN ]; then continue; fi
        [ -n "$out" ] && out="$out,"
        out="$out{\"number\":$n,\"url\":\"$(url "$n")\",\"isDraft\":$(draft_of "$n"),\"isCrossRepository\":$(fork_of "$n"),\"state\":\"$state\",\"baseRefName\":\"main\",\"mergeCommit\":$(merge_of "$n"),\"createdAt\":\"$(created_of "$n")\",\"closedAt\":$(closed_of "$n")}"
    done
    echo "[$out]"
    ;;
"pr create")
    branch=$(head_flag "$@")
    commit_at "refs/heads/$branch" >/dev/null || {
        echo "pull request create failed: head branch $branch does not exist" >&2
        exit 1
    }
    for dir in "$S"/pr/*/; do
        [ -d "$dir" ] || continue
        if [ "$(<"$dir/branch")" = "$branch" ] && [ "$(<"$dir/state")" = OPEN ] && [ ! -f "$dir/fork" ]; then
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
    flag --title "$@" > "$S/pr/$n/title"
    now_iso > "$S/pr/$n/created"
    if [ -f "$S/reviews_on_opening" ]; then sed "s/HEAD_OF_IT/$(head_of "$n")/g" "$S/reviews_on_opening" > "$S/pr/$n/reviews"; fi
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
    case "$*" in
        *"nodes(ids"*)
            nodes=""
            for arg in "$@"; do
                case "$arg" in "ids[]="*) id="${arg#*=}" ;; *) continue ;; esac
                if [ -f "$S/written/$id" ]; then
                    who=$(<"$S/written/$id")
                elif [[ "$id" == *_wf_* ]]; then
                    who="\"author\":$(viewer),\"editor\":null,\"lastEditedAt\":null"
                else
                    echo "gh: Could not resolve to a node with the global id of '$id'" >&2
                    exit 1
                fi
                nodes="${nodes:+$nodes,}{\"id\":\"$id\",$who}"
            done
            echo "{\"data\":{\"viewer\":$(viewer),\"nodes\":[$nodes]}}"
            exit 0 ;;
        *"node(id:"*authorAssociation*) echo '{"data":{"node":{"authorAssociation":"OWNER"}}}'; exit 0 ;;
        *"query SignedInAccount{"*) echo "{\"data\":{\"viewer\":$(viewer)}}"; exit 0 ;;
    esac
    if [[ "$*" == *--cache* ]]; then cat "$S/listing"; else cat "$S/fresh"; fi ;;
"issue list")
    if [ ! -f "$S/issues-by-second" ]; then
        or_empty "$S/issues"
        exit 0
    fi
    from=$(flag --search "$@" | sed -n 's/.*created:>=//p')
    if [ -n "$from" ] && [ -f "$S/refuse_further_pages" ]; then cat "$S/refuse_further_pages" >&2; exit 1; fi
    limit=$(flag --limit "$@")
    if [ "$limit" -gt 1000 ]; then limit=1000; fi
    sort -t "$(printf '\t')" -k1,1 -k2,2"${from:+r}" "$S/issues-by-second" | awk -F '\t' -v from="$from" -v limit="$limit" '
        $1 >= from && shown < limit { printf "%s%s", shown++ ? "," : "[", $2 }
        END { print shown ? "]" : "[]" }'
    ;;
"issue create")
    n=$(( $(cat "$S/last_created" 2>/dev/null || echo 99) + 1 ))
    echo "$n" > "$S/last_created"
    labels=""
    before=""
    for arg in "$@"; do
        if [ "$before" = --label ]; then labels="${labels:+$labels,}{\"name\":$(json_string "$arg")}"; fi
        before="$arg"
    done
    held=$(or_empty "$S/issues")
    held="${held%]}"
    if [ "$held" != "[" ]; then held="$held,"; fi
    printf '%s{"number":%s,"title":%s,"body":%s,"state":"OPEN","labels":[%s],"createdAt":"%s"}]' \
        "$held" "$n" "$(json_string "$(flag --title "$@")")" "$(json_string "$(flag --body "$@")")" "$labels" "$(now_iso)" > "$S/issues"
    echo "https://github.test/o/r/issues/$n"
    ;;
"issue comment")
    n="$1"
    shift
    printf '%s\n' "$(json_string "$(flag --body "$@")")" >> "$S/issue_comments-$n"
    exec 9>&-
    if [ -f "$S/comment_waits" ]; then
        gives_up=$(($(date +%s) + 300))
        while [ -d "$S" ] && [ ! -f "$S/comment_goes" ]; do
            if [ "$(date +%s)" -ge "$gives_up" ]; then
                echo "waited 5 minutes in vain: the test to let the comment go on" >&2
                exit 1
            fi
            sleep 0.05
        done
    fi
    ;;
"issue view")
    if [[ "$*" == *"--jq .id"* ]]; then echo "I_$1"; exit 0; fi
    if [[ "$*" == *body* ]] && [ -f "$S/issue_text-${1##*/}" ]; then cat "$S/issue_text-${1##*/}"; exit 0; fi
    if [[ "$*" == *body* ]] && [ -f "$S/issue_text" ]; then cat "$S/issue_text"; exit 0; fi
    issue="$1"
    shift
    repo=$(flag --repo "$@")
    out=""
    for dir in "$S"/pr/*/; do
        [ -d "$dir" ] || continue
        n="${dir%/}"
        n="${n##*/}"
        [ "$(<"$dir/state")" = OPEN ] || continue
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
    if [ -f "$d/stale_head" ]; then head=$(<"$d/stale_head"); rm "$d/stale_head"; fi
    merged=$(<"$d/merge_commit")
    if [ -n "$merged" ]; then merge_json="{\"oid\":\"$merged\"}"; else merge_json=null; fi
    printf '{"number":%s,"url":"%s","state":"%s","mergeCommit":%s,"headRefOid":"%s","mergeable":"%s","statusCheckRollup":%s,"reviews":%s,"comments":%s,"headRefName":"%s","createdAt":"%s","isDraft":%s,"isCrossRepository":%s,"id":"PR_wf_%s","title":%s,"body":%s,"baseRefName":"%s","author":{"login":"%s"}}\n' \
        "$n" "$(url "$n")" "$(<"$d/state")" "$merge_json" "$head" "$(mergeable_of "$n")" \
        "$(checks_of "$n" "$head")" "$(or_empty "$d/reviews")" "$(or_empty "$d/comments")" \
        "$(<"$d/branch")" "$(created_of "$n")" "$(draft_of "$n")" \
        "$(fork_of "$n")" "$n" "$(json_string "$(text_of "$d/title")")" "$(json_string "$(text_of "$d/body")")" \
        "$(text_or main "$d/base")" "$(text_or keeper "$d/author")"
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
    [ "$(<"$d/state")" = OPEN ] || { echo "pull request $n is not open" >&2; exit 1; }
    [ -f "$d/draft" ] && { echo "Pull request #$n is still a draft" >&2; exit 1; }
    head=$(head_of "$n")
    if [ -f "$d/stale_head" ]; then head=$(<"$d/stale_head"); fi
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
    main=$(commit_at refs/heads/main)
    branch=$(commit_at "refs/heads/$(branch_of "$n")")
    tree=$(git --git-dir="$O" merge-tree --write-tree "$main" "$branch")
    parents=(-p "$main")
    if [ "$how" = --squash ]; then
        if [ "$tree" = "$(git --git-dir="$O" rev-parse "$main^{tree}")" ]; then echo "nothing to commit" >&2; exit 1; fi
        message="squashed pull request $n"
    else
        parents+=(-p "$branch")
        message="merge pull request $n"
    fi
    git --git-dir="$O" -c user.name=gh -c user.email=gh@test commit-tree "$tree" "${parents[@]}" -m "$message" > "$d/merge_commit"
    git --git-dir="$O" update-ref refs/heads/main "$(<"$d/merge_commit")" "$main"
    echo MERGED > "$d/state"
    ;;
"pr close")
    if [ -f "$S/refuse_close" ]; then cat "$S/refuse_close" >&2; exit 1; fi
    echo CLOSED > "$S/pr/$(number_of "$1")/state"
    now_iso > "$S/pr/$(number_of "$1")/closed"
    ;;
"run view")
    if [ -f "$S/refuse-log" ]; then cat "$S/refuse-log" >&2; exit 1; fi
    if [ -f "$S/log" ]; then cat "$S/log"; fi
    ;;
"api repos/{owner}/{repo}/issues/comments/"*)
    comment=$(number_of "$command")
    echo "{\"id\":\"IC_wf_$comment\",\"text\":$(json_string "$(<"$S/comments/$comment")")}"
    ;;
"api repos/{owner}/{repo}/issues/"*/comments)
    n="${command%/comments}"
    mkdir -p "$S/comments"
    comment=$(( 7000 + $(find "$S/comments" -type f | wc -l) ))
    value_of body "$@" > "$S/comments/$comment"
    echo "$(url "$(number_of "$n")")#issuecomment-$comment"
    ;;
"api repos/"*/*/statuses/*)
    at="$S/statuses/$(number_of "$command")"
    context=$(value_of context "$@")
    mkdir -p "$at"
    printf '{"__typename":"StatusContext","context":"%s","state":"%s","targetUrl":"%s"}' \
        "$context" "$(value_of state "$@" | tr '[:lower:]' '[:upper:]')" "$(value_of target_url "$@")" > "$at/${context//\//-}"
    ;;
"api repos/{owner}/{repo}/collaborators/"*/permission)
    login="${command%/permission}"
    login="${login##*/}"
    if [ -f "$S/unknown-$login" ]; then echo "gh: Not Found (HTTP 404)" >&2; exit 1; fi
    text_or write "$S/permission-$login"
    ;;
"api repos/{owner}/{repo}/activity?ref=refs/heads/main&activity_type=force_push&"*)
    if [ -f "$S/moved_back_from" ]; then cat "$S/moved_back_from"; fi
    ;;
"api repos/{owner}/{repo}/pulls/"*/comments*)
    if [ -f "$S/refuse-inline" ]; then cat "$S/refuse-inline" >&2; exit 1; fi
    if [ -f "$S/inline" ]; then cat "$S/inline"; fi
    ;;
"api repos/{owner}/{repo}/pulls/"*)
    n=$(number_of "$command")
    case "$(<"$S/pr/$n/state")" in
        OPEN) echo '{"state":"open","merged":false}' ;;
        CLOSED) echo '{"state":"closed","merged":false}' ;;
        MERGED) echo '{"state":"closed","merged":true}' ;;
        *) exit 1 ;;
    esac
    ;;
"api repos/{owner}/{repo}/actions/jobs/"*)
    echo 7
    ;;
"api repos/{owner}/{repo}/actions/runs/"*)
    if [ -f "$S/run" ]; then cat "$S/run"; exit 0; fi
    echo "{\"actor\":$(viewer),\"triggering_actor\":$(viewer),\"repository\":{\"full_name\":\"o/r\"},\"head_repository\":{\"full_name\":\"o/r\"}}"
    ;;
"auth token")
    echo fake-token
    ;;
"api rate_limit")
    echo '{}'
    ;;
*)
    echo "the fake gh does not know $command" >&2
    exit 2
    ;;
esac
