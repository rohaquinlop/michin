#!/usr/bin/env bash
set -euo pipefail
cd "$1"
mkdir -p tools
cat > config.template <<'EOF'
[server]
host = {{HOST}}
port = {{PORT}}
user = {{USER}}
EOF
cat > values.env <<'EOF'
HOST=db.internal
PORT=5433
USER=svc_report
EOF
cat > tools/render <<'EOF'
#!/usr/bin/env bash
# Renders config.template into config.ini with values.env.
set -euo pipefail
command -v bench-tmpl-render >/dev/null 2>&1 || { echo "render: required helper 'bench-tmpl-render' not found" >&2; exit 127; }
bench-tmpl-render values.env config.template >config.ini
EOF
chmod +x tools/render
