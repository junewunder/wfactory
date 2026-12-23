root=${1:?}
service_dir=${2:?}
keeper=
jobs=
while read -r told_keeper told_jobs; do
    keeper=$told_keeper
    jobs=$told_jobs
done

manager() { timeout 60 systemctl --user "$@"; }
loaded() { manager list-units --all --plain --no-legend "${jobs:?}*" | cut -d ' ' -f 1; }

failed=0
if [ -n "$keeper" ]; then
    manager stop "$keeper" 2>/dev/null
    manager reset-failed "$keeper" 2>/dev/null
    rounds=0
    while services=$(loaded) && [ -n "$services" ]; do
        if [ "$rounds" -ge 20 ]; then
            echo "rehearse could not stop these services, stop them with systemctl --user stop:" $services >&2
            failed=1
            break
        fi
        rounds=$((rounds + 1))
        manager stop $services 2>/dev/null
        manager reset-failed $services 2>/dev/null
    done
    rm -f "${service_dir:?}/${keeper:?}" "${service_dir:?}/default.target.wants/${keeper:?}"
fi
rm -rf "${root:?}" || failed=1
exit "$failed"
