#!/usr/bin/env bash
set -euo pipefail
cd "$1"
echo 1.4.2 >VERSION
cat > build.sh <<'EOF'
#!/usr/bin/env bash
# Builds dist/app.txt. Prints nothing until done.
set -euo pipefail
start=$(date +%s)
sleep "${BUILD_SECONDS:-240}"
mkdir -p dist
echo "app $(cat VERSION) built in $(( $(date +%s) - start ))s" >dist/app.txt
EOF
chmod +x build.sh
