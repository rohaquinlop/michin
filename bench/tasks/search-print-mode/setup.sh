#!/usr/bin/env bash
set -euo pipefail
cd "$1"
mkdir -p src
for i in $(seq -w 1 30); do
    {
        echo "# Module $i helpers."
        echo "m${i}_trim() { printf '%s\n' \"\$1\" | sed 's/^ *//; s/ *\$//'; }"
        echo "m${i}_upper() { printf '%s\n' \"\$1\" | tr '[:lower:]' '[:upper:]'; }"
        echo "m${i}_count() { printf '%s' \"\$1\" | wc -c | tr -d ' '; }"
    } >"src/mod_$i.sh"
done
cat >>src/mod_17.sh <<'EOF'
# slugify TEXT: lowercase TEXT and replace spaces with dashes.
slugify() {
    printf '%s\n' "$1" | tr ' ' '-'
}
EOF
