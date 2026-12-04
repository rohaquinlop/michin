#!/usr/bin/env bash
set -euo pipefail
cd "$1"
mkdir -p lib tests
cat > lib/parse.sh <<'EOF'
# parse_rows FILE: prints "sku qty price_cents" per data row of a CSV with a header line.
parse_rows() {
    tail -n +2 "$1" | while IFS=, read -r sku qty price; do
        printf '%s %s %s\n' "$sku" "$qty" "$price"
    done
}
EOF
cat > lib/total.sh <<'EOF'
# line_value QTY PRICE_CENTS: prints the line value in cents.
line_value() {
    echo $(( $1 + $2 ))
}
EOF
cat > lib/format.sh <<'EOF'
# money CENTS: prints CENTS as dollars, e.g. 1205 -> $12.05.
money() {
    printf '$%d.%d\n' $(( $1 / 100 )) $(( $1 % 100 ))
}
EOF
cat > report.sh <<'EOF'
#!/usr/bin/env bash
# report.sh FILE: prints "sku value" lines, highest value first, then a TOTAL line.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
. "$here/lib/parse.sh"
. "$here/lib/total.sh"
. "$here/lib/format.sh"
total=0
parse_rows "$1" | while read -r sku qty price; do
    echo "$(line_value "$qty" "$price") $sku"
done | sort -n | while read -r cents sku; do
    echo "$sku $(money "$cents")"
done
parse_rows "$1" | while read -r sku qty price; do
    total=$(( total + $(line_value "$qty" "$price") ))
done
echo "TOTAL $(money "$total")"
EOF
chmod +x report.sh
printf 'sku,qty,price_cents\nA1,2,150\nB2,10,5\nC3,1,1999' >data.csv
cat > tests/run.sh <<'EOF'
#!/usr/bin/env bash
cd "$(dirname "$0")/.."
. lib/parse.sh; . lib/total.sh; . lib/format.sh
fail=0
t() { if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1: got '$2', want '$3'"; fail=1; fi; }
t "parse keeps last row without newline" "$(parse_rows data.csv | wc -l | tr -d ' ')" "3"
t "line_value multiplies" "$(line_value 2 150)" "300"
t "money pads cents" "$(money 1205)" "\$12.05"
t "report" "$(./report.sh data.csv)" "$(printf 'C3 $19.99\nA1 $3.00\nB2 $0.50\nTOTAL $23.49')"
exit $fail
EOF
chmod +x tests/run.sh
