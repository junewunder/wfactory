#!/bin/sh
# share.sh CENTS NAME... prints how many cents each person owes for a bill.
# A bill that leaves cents over is refused: who pays those is the owner's choice, and it is still open.
cents=$1
shift
if [ "$#" = 0 ]; then
    echo "name at least one person" >&2
    exit 2
fi
over=$((cents % $#))
if [ "$over" != 0 ]; then
    echo "cents left over: $over, and who pays them is not settled" >&2
    exit 3
fi
echo "$((cents / $#))"
