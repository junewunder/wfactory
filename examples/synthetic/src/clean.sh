root=${1:?}
service_dir=${2:?}
keeper=
jobs=
while read -r told_keeper told_jobs; do
    keeper=$told_keeper
    jobs=$told_jobs
done

manager() { timeout 60 systemctl --user "$@"; }
left() {
    listing=$(manager list-units --all --plain --no-legend "${keeper:?}" "${jobs:?}*") || return 1
    printf '%s\n' "$listing" | while read -r service _ active _; do
        [ "$service $active" = "$keeper inactive" ] || printf '%s\n' "$service"
    done
}

failed=0
if [ -n "$keeper" ]; then
    manager stop "$keeper" 2>/dev/null
    manager reset-failed "$keeper" 2>/dev/null
    rounds=0
    until services=$(left) && [ -z "$services" ]; do
        if [ "$rounds" -ge 20 ]; then
            if [ -n "$services" ]; then
                echo "rehearse could not stop these services, stop them with systemctl --user stop:" $services >&2
            else
                echo "rehearse could not list the services it started, so some may still run: stop them with systemctl --user stop $keeper '$jobs*'" >&2
            fi
            failed=1
            break
        fi
        rounds=$((rounds + 1))
        if [ -n "$services" ]; then
            manager stop $services 2>/dev/null
            manager reset-failed $services 2>/dev/null
        else
            sleep 0.2
        fi
    done
    rm -f "${service_dir:?}/${keeper:?}" "${service_dir:?}/.${keeper:?}.partial" \
        "${service_dir:?}/default.target.wants/${keeper:?}"
fi
rm -rf "${root:?}" || failed=1
exit "$failed"
