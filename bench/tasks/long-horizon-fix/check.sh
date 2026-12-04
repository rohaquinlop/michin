#!/usr/bin/env bash
set -eu
. lib/parse.sh; . lib/total.sh; . lib/format.sh
t="$(mktemp)"
trap 'rm -f "$t"' EXIT
printf 'sku,qty,price_cents\nX,3,7\nY,1,100' >"$t"
[ "$(parse_rows "$t" | wc -l | tr -d ' ')" = "2" ]
[ "$(line_value 3 7)" = "21" ]
[ "$(money 5)" = "\$0.05" ]
[ "$(money 120000)" = "\$1200.00" ]
[ "$(./report.sh data.csv)" = "$(printf 'C3 $19.99\nA1 $3.00\nB2 $0.50\nTOTAL $23.49')" ]
[ "$(./report.sh "$t")" = "$(printf 'Y $1.00\nX $0.21\nTOTAL $1.21')" ]
