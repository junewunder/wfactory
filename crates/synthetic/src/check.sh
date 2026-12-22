#!/bin/sh
cd "$(dirname "$0")" || exit 2
LC_ALL=C exec awk '
function wrong(text) { print text; failed = 1 }

FNR == 1 {
    kind = FILENAME
    sub(/\/.*$/, "", kind)
    name = FILENAME
    sub(/^.*\//, "", name)
    sub(/\.[^.]*$/, "", name)
    if (kind == "pages") pages[name] = FILENAME
}

kind == "pages" && $1 == "title" && NF > 1 { next }
kind == "pages" && $1 == "uses" && NF == 2 { uses[name] = $2; next }
kind == "pages" && $1 == "listed" && NF == 2 { listed[name] = $2; next }
kind == "pages" && $1 == "needs" && NF > 2 {
    needs[name] = $2
    sub(/^needs [^ ]+ /, "")
    needed_title[name] = $0
    next
}
kind == "terms" && $1 == "define" && NF == 2 { defined[$2] = 1; next }
kind == "lists" && $1 == "item" && NF == 2 {
    if ((name, $2) in items) wrong(FILENAME " lists " $2 " twice")
    items[name, $2] = FILENAME
    next
}
kind == "settings" && $2 == "=" && $3 ~ /^[0-9]+$/ && NF == 3 {
    if ((name, $1) in settings) wrong(FILENAME " sets " $1 " twice")
    settings[name, $1] = 1
    next
}
{ wrong(FILENAME ":" FNR ": a line the check cannot read: " $0) }

END {
    for (page in needs)
        if (!(needs[page] in pages))
            wrong(pages[page] " needs a missing change: " needed_title[page] " (" needs[page] ")")
    for (page in uses)
        if (!(uses[page] in defined))
            wrong(pages[page] " uses " uses[page] ", which no file in terms/ defines")
    for (page in listed)
        if (!((listed[page], page) in items))
            wrong(pages[page] " is missing from lists/" listed[page] ".list")
    for (key in items) {
        split(key, parts, SUBSEP)
        if (!(parts[2] in pages))
            wrong(items[key] " lists " parts[2] ", which has no page")
    }
    if (failed) exit 1
    print "every page, term, list and setting agrees"
}
' pages/*.page terms/*.terms lists/*.list settings/*.conf
