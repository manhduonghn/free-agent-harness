#!/usr/bin/env bash
# Chạy nhanh Free Agent Harness.
#   bash start.sh
#   bash start.sh --web:8787 mypass
#   bash start.sh -C /duong/dan/repo
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
workspace="${HARNESS_ROOT:-$PWD}"

for bin in "${HARNESS_BIN:-}" "$here/rust/target/release/harness-host" "$here/rust/target/debug/harness-host" "$(command -v harness 2>/dev/null || true)" "$(command -v harness-host 2>/dev/null || true)"; do
  if [ -n "$bin" ] && [ -x "$bin" ]; then
    exec "$bin" --web -C "$workspace" "$@"
  fi
done

echo "Không tìm thấy binary 'harness'. Cài bằng:" >&2
echo "  curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh | bash" >&2
exit 1
