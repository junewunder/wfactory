#!/bin/sh
got=$(printf 'tea,3\ncake,4\n' | sh total.sh)
if [ "$got" = 7 ]; then
    echo "ok two amounts"
else
    echo "not ok two amounts: expected 7, got $got"
    exit 1
fi
