#!/usr/bin/env bash
set -euo pipefail
cd "$1"
mkdir -p src
cat > src/strutil.sh <<'EOF'
# pad_left WIDTH TEXT: prints TEXT right-aligned in a field of WIDTH spaces.
pad_left() {
    local width="$1" text="$2"
    while [ "${#text}" -lt "$width" ]; do
        text="$text "
    done
    printf '%s\n' "$text"
}
EOF
cat > test.sh <<'EOF'
#!/usr/bin/env bash
. src/strutil.sh
[ "$(pad_left 5 ab)" = "   ab" ] || { echo "FAIL: pad_left 5 ab -> '$(pad_left 5 ab)'"; exit 1; }
echo ok
EOF
chmod +x test.sh
