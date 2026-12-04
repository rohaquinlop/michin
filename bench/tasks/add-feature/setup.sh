#!/usr/bin/env bash
set -euo pipefail
cd "$1"
cat > todo.sh <<'EOF'
#!/usr/bin/env bash
# Usage: todo.sh add TEXT | todo.sh list
set -euo pipefail
file="${TODO_FILE:-todo.txt}"
case "${1:-}" in
    add) shift; printf '%s\n' "$*" >>"$file" ;;
    list) [ -f "$file" ] && nl -w1 -s'. ' "$file" || true ;;
    *) echo "usage: todo.sh add TEXT | list" >&2; exit 2 ;;
esac
EOF
chmod +x todo.sh
