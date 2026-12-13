#!/usr/bin/env bash
# Kiểm tra `newest_release_tag` trong install.sh mà không cần mạng.
#
# Lý do có test này: bản đầu dùng awk trên JSON xuống dòng đẹp, nên khi gặp
# JSON nén (một dòng) nó đọc `tag_name` cuối cùng và chọn sai release cũ. Test
# khóa lại 3 hành vi: JSON đẹp, JSON nén, và bỏ qua draft.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
tmp="$(mktemp -d "${TMPDIR:-/tmp}/harness-install-test.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

# Tách riêng hàm cần test từ install.sh (hàm top-level, kết thúc bằng "}").
awk '/^newest_release_tag\(\)/,/^}/' "$root/install.sh" > "$tmp/fn.sh"
if [ ! -s "$tmp/fn.sh" ]; then
    echo "không tách được newest_release_tag từ install.sh" >&2
    exit 1
fi

cat > "$tmp/pretty.json" <<'JSON'
[
  {
    "tag_name": "pre-release",
    "name": "Pre-release abc1234",
    "draft": false,
    "assets": [
      { "name": "harness-host-linux-x86_64.tar.gz" },
      { "name": "SHA256SUMS.txt" }
    ]
  },
  {
    "tag_name": "v0.1.11",
    "name": "Free Agent Harness v0.1.11",
    "draft": false,
    "assets": [
      { "name": "harness-host-linux-x86_64.tar.gz" }
    ]
  }
]
JSON

# Cùng nội dung nhưng nén một dòng, giống `gh api` / proxy tối giản.
tr -d '\n' < "$tmp/pretty.json" | tr -s ' ' > "$tmp/compact.json"

# Release mới nhất là draft và có asset: phải bỏ qua, chọn bản công khai.
cat > "$tmp/draft.json" <<'JSON'
[
  {
    "tag_name": "draft-only",
    "draft": true,
    "assets": [
      { "name": "harness-host-linux-x86_64.tar.gz" }
    ]
  },
  {
    "tag_name": "v9.9.9",
    "draft": false,
    "assets": [
      { "name": "harness-host-linux-x86_64.tar.gz" }
    ]
  }
]
JSON

# Release mới hơn nhưng không có asset cho nền tảng hiện tại: phải chọn bản
# kế tiếp thật sự có asset (tránh cài rồi 404).
cat > "$tmp/other-platform.json" <<'JSON'
[
  {
    "tag_name": "v9.9.9",
    "draft": false,
    "assets": [
      { "name": "harness-host-windows-x86_64.zip" }
    ]
  },
  {
    "tag_name": "v0.1.12",
    "draft": false,
    "assets": [
      { "name": "harness-host-linux-x86_64.tar.gz" }
    ]
  }
]
JSON

asset="linux-x86_64"
REPO="example/repo"
FIXTURE=""
fetch_stdout() { cat "$FIXTURE"; }
# shellcheck disable=SC1090
. "$tmp/fn.sh"

check() { # file expected label
    FIXTURE="$1"
    local got
    got="$(newest_release_tag || true)"
    if [ "$got" != "$2" ]; then
        echo "FAIL $3: mong đợi '$2', nhận '$got'" >&2
        exit 1
    fi
    echo "ok  $3 -> $got"
}

check "$tmp/pretty.json" "pre-release" "JSON xuống dòng"
check "$tmp/compact.json" "pre-release" "JSON nén một dòng"
check "$tmp/draft.json" "v9.9.9" "bỏ qua draft"
check "$tmp/other-platform.json" "v0.1.12" "bỏ qua bản thiếu asset"
