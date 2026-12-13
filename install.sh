#!/usr/bin/env bash
# Cài `harness` (binary) cho Android (Termux/bionic) và Linux (x86_64/arm64).
#
#   curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh | bash
#
# Nếu curl hỏng (lệch libcurl/libssl), dùng wget:
#   wget -qO- https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh | bash
#
# Mặc định script tải binary mới nhất từ GitHub Releases, kiểm tra SHA256, cài
# vào $PREFIX/bin, /usr/local/bin hoặc ~/.local/bin, rồi mở server tại thư mục hiện tại để
# in ra link kèm mật khẩu.
#
# Cờ:
#   --no-start        chỉ cài, không chạy server
#   --dir DIR         thư mục cài binary (mặc định $PREFIX/bin, /usr/local/bin hoặc ~/.local/bin)
#   --workspace DIR   workspace cho server (mặc định thư mục hiện tại; --root là alias)
#   --version TAG     cài bản cụ thể, ví dụ v0.1.0
#   -h, --help        trợ giúp
#
# Biến môi trường tương đương: HARNESS_INSTALL_DIR, HARNESS_VERSION,
# HARNESS_CONFIG_HOME, HARNESS_NO_START=1, HARNESS_WITH_DEPS=1, HARNESS_PORT
# (port khi tự chạy), HARNESS_REPO.

set -euo pipefail

REPO="${HARNESS_REPO:-manhduonghn/free-agent-harness}"
VERSION="${HARNESS_VERSION:-}"
STABLE=0
INSTALL_DIR="${HARNESS_INSTALL_DIR:-}"
PORT="${HARNESS_PORT:-}"
ROOT=""
START=1
DEPS=0

if [ "${HARNESS_NO_START:-0}" = "1" ]; then
    START=0
fi
if [ "${HARNESS_WITH_DEPS:-0}" = "1" ]; then
    DEPS=1
fi

if [ -t 1 ]; then
    BOLD=$'\033[1m'
    DIM=$'\033[2m'
    GREEN=$'\033[32m'
    YELLOW=$'\033[33m'
    RED=$'\033[31m'
    RESET=$'\033[0m'
else
    BOLD=""
    DIM=""
    GREEN=""
    YELLOW=""
    RED=""
    RESET=""
fi

say() { printf '%s\n' "$*"; }
ok() { printf '%s %s\n' "${GREEN}✔${RESET}" "$*"; }
warn() { printf '%s %s\n' "${YELLOW}!${RESET}" "$*" >&2; }
die() {
    printf '%s %s\n' "${RED}✖${RESET}" "$*" >&2
    exit 1
}

usage() {
    cat <<'EOF'
Cài harness (Android/Termux, Linux x86_64/arm64).

Dùng:
  install.sh [--no-start] [--with-deps] [--dir DIR] [--workspace DIR] [--version TAG] [--stable]

  --no-start        chỉ cài binary, không chạy server
  --with-deps       cài thêm thư viện/công cụ runtime (git, curl, openssl, CA, tar, unzip)
  --dir DIR         thư mục cài (mặc định $PREFIX/bin, /usr/local/bin, ~/.local/bin)
  --workspace DIR   workspace cho server (mặc định thư mục hiện tại)
  --root DIR        tương đương --workspace (giữ để tương thích)
  --version TAG     bản cụ thể, ví dụ v0.1.14 hoặc pre-release
  --stable          chỉ lấy bản stable mới nhất (bỏ qua pre-release của main)
  -h, --help        trợ giúp

Mặc định script lấy bản mới nhất có asset cho nền tảng hiện tại, bao gồm cả
rolling pre-release của `main`, để người dùng nhận ngay các fix mới.

Ví dụ trên Termux/Android:
  curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh | bash

Trên Ubuntu/proot:
  wget -qO- https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/install.sh | bash

Nếu curl hỏng, thay bằng wget như trên.
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --no-start)
            START=0
            ;;
        --start)
            START=1
            ;;
        --with-deps | --deps)
            DEPS=1
            ;;
        --no-deps)
            DEPS=0
            ;;
        --dir)
            [ "$#" -ge 2 ] || die "--dir cần giá trị"
            INSTALL_DIR="$2"
            shift
            ;;
        --root | --workspace)
            [ "$#" -ge 2 ] || die "$1 cần giá trị"
            ROOT="$2"
            shift
            ;;
        --version)
            [ "$#" -ge 2 ] || die "--version cần giá trị"
            VERSION="$2"
            shift
            ;;
        --stable)
            STABLE=1
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            usage >&2
            die "cờ không hỗ trợ: $1"
            ;;
    esac
    shift
done

# -- nhận diện nền tảng -------------------------------------------------

os="$(uname -s)"
arch="$(uname -m)"
kernel="$(uname -o 2>/dev/null || true)"

# Phân biệt bionic (Android/Termux, kể cả app khác đóng gói Termux) với glibc
# (Ubuntu/Debian proot trên Android, máy Linux arm64...). Không đoán chỉ dựa
# vào `uname -o` vì Ubuntu trong proot vẫn thấy kernel Android.
detect_libc() {
    if command -v getconf >/dev/null 2>&1 \
        && getconf GNU_LIBC_VERSION >/dev/null 2>&1; then
        printf 'glibc'
    elif command -v ldd >/dev/null 2>&1 \
        && ldd --version 2>&1 | grep -qi 'musl'; then
        printf 'musl'
    elif command -v ldd >/dev/null 2>&1 \
        && ldd --version 2>&1 | grep -qi 'GNU C Library\|GLIBC'; then
        printf 'glibc'
    elif [ -e /system/bin/linker64 ] || [ "$kernel" = "Android" ]; then
        printf 'bionic'
    else
        printf 'unknown'
    fi
}

libc="$(detect_libc)"

case "$os" in
    Linux)
        if [ "$arch" = "aarch64" ] || [ "$arch" = "arm64" ]; then
            case "$libc" in
                bionic)
                    asset="android-aarch64"
                    platform="Android arm64 (bionic)"
                    ;;
                glibc)
                    asset="linux-aarch64"
                    platform="Linux arm64 (glibc)"
                    ;;
                *)
                    die "Linux arm64 ($libc) chưa có binary phát hành; tự build từ rust/ hoặc dùng Termux/proot glibc."
                    ;;
            esac
        elif [ "$arch" = "x86_64" ] || [ "$arch" = "amd64" ]; then
            if [ "$libc" = "musl" ]; then
                die "Linux x86_64 dùng musl (Alpine) chưa có binary phát hành; tự build từ rust/ hoặc dùng bản glibc."
            fi
            asset="linux-x86_64"
            platform="Linux x86_64"
        else
            die "chưa hỗ trợ kiến trúc $arch (có Android arm64, Linux x86_64, Linux arm64 glibc)."
        fi
        ;;
    *)
        die "script này chạy trên Linux/Android (Termux, proot Ubuntu...). Windows tải file .zip tại https://github.com/$REPO/releases/latest"
        ;;
esac

# -- công cụ tải / giải nén --------------------------------------------

# curl/wget có thể tồn tại nhưng hỏng (lệch libcurl/libssl, linker Android),
# nên phải thử một request HTTPS thật thay vì chỉ kiểm tra `command -v`.
probe_curl() {
    command -v curl >/dev/null 2>&1 || return 1
    curl -fsS --connect-timeout 10 -o /dev/null \
        "https://github.com/$REPO/releases/latest" >/dev/null 2>&1
}

# Giống transport `curl sạch` của harness: bỏ LD_LIBRARY_PATH/LD_PRELOAD.
# Trên Android, curl có thể chết linker chỉ vì biến này trỏ vào lib của môi
# trường khác; thử cách này trước khi đụng tới package manager.
probe_curl_clean() {
    command -v curl >/dev/null 2>&1 || return 1
    env -u LD_LIBRARY_PATH -u LD_PRELOAD curl -fsS --connect-timeout 10 \
        -o /dev/null "https://github.com/$REPO/releases/latest" >/dev/null 2>&1
}

probe_wget() {
    command -v wget >/dev/null 2>&1 || return 1
    wget -q --timeout=10 -O /dev/null \
        "https://github.com/$REPO/releases/latest" >/dev/null 2>&1
}

# Gọi curl theo chế độ đã chọn (`curl` hoặc `curl-clean`).
curl_cmd() {
    if [ "$DL" = "curl-clean" ]; then
        env -u LD_LIBRARY_PATH -u LD_PRELOAD curl "$@"
    else
        curl "$@"
    fi
}

# Package manager nào có mặt thì dùng, không giả định Termux.
pm=""
for candidate in pkg apt-get dnf pacman apk brew; do
    if command -v "$candidate" >/dev/null 2>&1; then
        pm="$candidate"
        break
    fi
done

tool_hint() { # tool
    case "$pm" in
        pkg) printf 'pkg install %s' "$1" ;;
        apt-get) printf 'sudo apt-get install %s' "$1" ;;
        dnf) printf 'sudo dnf install %s' "$1" ;;
        pacman) printf 'sudo pacman -S %s' "$1" ;;
        apk) printf 'sudo apk add %s' "$1" ;;
        brew) printf 'brew install %s' "$1" ;;
        *) printf 'cài %s' "$1" ;;
    esac
}

repair_downloader() {
    case "$pm" in
        pkg)
            # libcurl có thể cần libssl mới hơn: cài openssl trước, rồi curl.
            pkg update -y >/dev/null 2>&1 || true
            pkg install -y openssl curl || pkg upgrade -y
            ;;
        apt-get)
            [ "$(id -u 2>/dev/null || echo 1)" = 0 ] \
                && apt-get update \
                && apt-get install -y openssl curl
            ;;
        dnf)
            [ "$(id -u 2>/dev/null || echo 1)" = 0 ] \
                && dnf install -y openssl curl
            ;;
        pacman)
            [ "$(id -u 2>/dev/null || echo 1)" = 0 ] \
                && pacman -Sy --noconfirm curl openssl
            ;;
        apk)
            [ "$(id -u 2>/dev/null || echo 1)" = 0 ] \
                && apk update \
                && apk add --no-cache curl openssl
            ;;
        brew)
            brew install curl openssl
            ;;
        *)
            return 1
            ;;
    esac
}

if probe_curl; then
    DL=curl
elif probe_curl_clean; then
    DL=curl-clean
    say "curl cần bỏ LD_LIBRARY_PATH/LD_PRELOAD mới chạy; dùng chế độ curl sạch."
elif probe_wget; then
    DL=wget
elif [ -n "$pm" ]; then
    say "curl/wget chưa dùng được; thử sửa bằng $pm..."
    repair_downloader >/dev/null 2>&1 || true
    if probe_curl; then
        DL=curl
    elif probe_curl_clean; then
        DL=curl-clean
    elif probe_wget; then
        DL=wget
    else
        die "vẫn không tải được. Chạy thủ công: $(tool_hint curl); $(tool_hint openssl), rồi thử lại."
    fi
else
    die "cần curl hoặc wget chạy được. Chạy: $(tool_hint curl)"
fi

command -v tar >/dev/null 2>&1 || die "cần tar để giải nén. Chạy: $(tool_hint tar)"

fetch_file() { # url dest
    if [ "$DL" = wget ]; then
        wget -q --tries=3 --timeout=20 -O "$2" "$1"
    else
        curl_cmd -fsSL --retry 3 --retry-delay 1 --connect-timeout 20 -o "$2" "$1"
    fi
}

fetch_stdout() { # url
    if [ "$DL" = wget ]; then
        wget -qO- --tries=2 --timeout=20 "$1"
    else
        curl_cmd -fsSL --retry 2 --connect-timeout 20 "$1"
    fi
}

# Tag mới nhất (gồm cả pre-release) có asset cho nền tảng hiện tại.
# GitHub `/releases/latest` bỏ qua pre-release, nên bản cài mặc định trước đây
# kẹt ở stable cũ (v0.1.11) dù `main` đã có fix. API `/releases` trả về cả
# pre-release, sắp xếp mới nhất trước.
newest_release_tag() {
    local body=""
    body="$(fetch_stdout "https://api.github.com/repos/$REPO/releases?per_page=30" 2>/dev/null || true)"
    [ -n "$body" ] || return 1
    # GitHub trả JSON xuống dòng đẹp, nhưng proxy/gh có thể trả JSON nén một
    # dòng. Tách theo dấu phẩy để mỗi trường nằm một dòng, rồi ghép tag_name
    # với asset gần nhất; bỏ qua draft. Không `exit` sớm để tránh SIGPIPE.
    printf '%s\n' "$body" | tr ',' '\n' | awk -v want="harness-host-$asset.tar.gz" '
        /"tag_name"[[:space:]]*:/ {
            line=$0
            sub(/.*"tag_name"[[:space:]]*:[[:space:]]*"/, "", line)
            sub(/".*/, "", line)
            tag=line
            draft=0
        }
        /"draft"[[:space:]]*:[[:space:]]*true/ { draft=1 }
        index($0, want) > 0 && tag != "" && draft == 0 && !found {
            print tag
            found=1
        }
    '
}

stable_release_tag() {
    local tag=""
    if [ "$DL" != wget ]; then
        local redirect=""
        redirect="$(curl_cmd -fsS -o /dev/null -w '%{redirect_url}' \
            "https://github.com/$REPO/releases/latest" 2>/dev/null || true)"
        case "$redirect" in
            */tag/*) tag="${redirect##*/}" ;;
        esac
    fi
    if [ -z "$tag" ]; then
        local body=""
        body="$(fetch_stdout "https://api.github.com/repos/$REPO/releases/latest" 2>/dev/null || true)"
        tag="$(printf '%s\n' "$body" | tr ',' '\n' \
            | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' \
            | head -n 1)"
    fi
    if [ -z "$tag" ]; then
        return 1
    fi
    printf '%s' "$tag"
}

resolve_version() {
    if [ -n "$VERSION" ]; then
        case "$VERSION" in
            v*) ;;
            [0-9]*) VERSION="v$VERSION" ;;
        esac
        printf '%s' "$VERSION"
        return 0
    fi
    if [ "$STABLE" != "1" ]; then
        local newest=""
        newest="$(newest_release_tag || true)"
        if [ -n "$newest" ]; then
            printf '%s' "$newest"
            return 0
        fi
    fi
    stable_release_tag
}

# -- tải + xác minh -----------------------------------------------------

tag="$(resolve_version)" || die "không xác định được bản mới nhất. Đặt HARNESS_VERSION=v0.1.0 rồi chạy lại."
archive="harness-host-$asset.tar.gz"
url="https://github.com/$REPO/releases/download/$tag/$archive"

tmp="$(mktemp -d 2>/dev/null || true)"
if [ -z "$tmp" ]; then
    tmp="$HOME/.cache/harness-install.$$"
    mkdir -p "$tmp"
fi
trap 'rm -rf "$tmp"' EXIT

say "${BOLD}Free Agent Harness${RESET} ${DIM}($platform, $tag)${RESET}"
say "Đang tải $archive ..."
fetch_file "$url" "$tmp/$archive" || die "tải $archive thất bại: $url"

expected=""
if fetch_file "https://github.com/$REPO/releases/download/$tag/SHA256SUMS.txt" \
    "$tmp/SHA256SUMS.txt" 2>/dev/null; then
    while IFS= read -r line; do
        hash="${line%% *}"
        name="${line##* }"
        name="${name#\*}"
        if [ "$name" = "$archive" ]; then
            expected="$hash"
            break
        fi
    done <"$tmp/SHA256SUMS.txt"
else
    warn "không tải được SHA256SUMS.txt, bỏ qua kiểm tra toàn vẹn"
fi

if [ -n "$expected" ]; then
    actual=""
    if command -v sha256sum >/dev/null 2>&1; then
        actual="$(sha256sum "$tmp/$archive")"
        actual="${actual%% *}"
    elif command -v shasum >/dev/null 2>&1; then
        actual="$(shasum -a 256 "$tmp/$archive")"
        actual="${actual%% *}"
    elif command -v openssl >/dev/null 2>&1; then
        actual="$(openssl dgst -sha256 "$tmp/$archive")"
        actual="${actual##* }"
    fi
    if [ -z "$actual" ]; then
        warn "không có công cụ SHA256, bỏ qua kiểm tra toàn vẹn"
    elif [ "$actual" != "$expected" ]; then
        die "SHA256 không khớp (mong đợi $expected, nhận $actual). Huỷ cài đặt."
    else
        ok "SHA256 khớp"
    fi
fi

tar -xzf "$tmp/$archive" -C "$tmp" || die "giải nén thất bại"
binary="$tmp/harness-host-$asset"
[ -f "$binary" ] || binary="$tmp/harness-host"
[ -f "$binary" ] || die "archive không chứa harness-host-$asset"

# -- cài vào PATH -------------------------------------------------------

pick_dir() {
    if [ -n "$INSTALL_DIR" ]; then
        printf '%s' "$INSTALL_DIR"
        return 0
    fi
    if [ -n "${PREFIX:-}" ] && [ -d "$PREFIX/bin" ] && [ -w "$PREFIX/bin" ]; then
        printf '%s' "$PREFIX/bin"
        return 0
    fi
    if [ -d /usr/local/bin ] && [ -w /usr/local/bin ]; then
        printf '%s' /usr/local/bin
        return 0
    fi
    if mkdir -p "$HOME/.local/bin" 2>/dev/null; then
        printf '%s' "$HOME/.local/bin"
        return 0
    fi
    return 1
}

install_dir="$(pick_dir)" || die "không tìm được thư mục cài; dùng --dir DIR"
mkdir -p "$install_dir"
install_dir="$(cd "$install_dir" && pwd -P)"
target="$install_dir/harness"
compat="$install_dir/harness-host"

# Ghi ra file tạm rồi mv để không làm hỏng binary đang chạy khi cập nhật.
staged="$install_dir/.harness.$$"
cp "$binary" "$staged"
chmod 755 "$staged"
if ! "$staged" --version >/dev/null 2>&1; then
    rm -f "$staged"
    die "binary không chạy được trên máy này (sai kiến trúc hoặc thiếu thư viện)."
fi
mv -f "$staged" "$target"
chmod 755 "$target"
# alias tương thích tên cũ
ln -sf "harness" "$compat" 2>/dev/null || cp "$target" "$compat"

installed_version="$("$target" --version 2>/dev/null || true)"
ok "Đã cài ${installed_version:-harness} vào $target"

# -- cấu hình mặc định --------------------------------------------------
# Binary không nhúng config. Thiếu `harness.toml`, host rơi về mặc định
# `approval = "suggest"` và hỏi quyền ở mọi lệnh ghi/chạy — đúng triệu chứng
# "hỏi quyền lặp lại". Chỉ ghi file khi người dùng chưa có để không đè cấu hình.
config_home="${HARNESS_CONFIG_HOME:-}"
if [ -z "$config_home" ]; then
    if [ -n "${XDG_CONFIG_HOME:-}" ]; then
        config_home="$XDG_CONFIG_HOME/free-harness"
    elif [ -n "${HOME:-}" ]; then
        config_home="$HOME/.config/free-harness"
    else
        config_home="."
    fi
fi
mkdir -p "$config_home" 2>/dev/null || true
for name in harness.toml providers.toml; do
    dest="$config_home/$name"
    if [ -f "$dest" ]; then
        continue
    fi
    staged_cfg="$dest.tmp.$$"
    if fetch_file "https://raw.githubusercontent.com/$REPO/$tag/config/$name" "$staged_cfg" 2>/dev/null \
        || fetch_file "https://raw.githubusercontent.com/$REPO/main/config/$name" "$staged_cfg" 2>/dev/null; then
        mv -f "$staged_cfg" "$dest"
        ok "Đã cài cấu hình mặc định: $dest"
    else
        rm -f "$staged_cfg" 2>/dev/null || true
        warn "không tải được config/$name; harness dùng giá trị mặc định"
    fi
done

case ":${PATH:-}:" in
    *":$install_dir:"*) ;;
    *)
        warn "$install_dir chưa có trong PATH; dùng trực tiếp: $target"
        ;;
esac

# -- thư viện/công cụ phụ thuộc (tuỳ chọn) ------------------------------

if [ "$DEPS" = "1" ]; then
    deps_url="https://raw.githubusercontent.com/$REPO/main/scripts/install-deps.sh"
    deps_script="$tmp/install-deps.sh"
    say ""
    say "Đang cài thư viện/công cụ cho harness..."
    if fetch_file "$deps_url" "$deps_script" 2>/dev/null; then
        # Không truyền stdin để script con không đọc nhầm phần còn lại của pipe.
        bash "$deps_script" --yes </dev/null \
            || warn "cài phụ thuộc chưa hoàn tất; xem hướng dẫn ở trên rồi chạy lại."
    else
        warn "không tải được $deps_url"
        warn "chạy thủ công: curl -fsSL $deps_url | bash"
    fi
fi

if [ -z "$ROOT" ]; then
    ROOT="$PWD"
fi

# Binary <= 0.1.0 chưa có -C/--workdir; dùng --root cho tương thích ngược.
workdir_flag="-C"
if ! "$target" serve --help 2>&1 | grep -q -- "-C"; then
    workdir_flag="--root"
fi

if [ "$START" = "1" ]; then
    # exec thay thế tiến trình nên phải dọn trước, nếu không EXIT trap không chạy.
    rm -rf "$tmp"
    trap - EXIT
    say ""
    say "Đang mở Harness cho thư mục: ${BOLD}$ROOT${RESET}"
    say "${DIM}Ctrl+C để dừng server.${RESET}"
    say ""
    # Tương thích cả binary cũ (harness-host serve) lẫn CLI mới (harness --web).
    if "$target" --help 2>&1 | grep -q -- "--web"; then
        if [ -n "$PORT" ]; then
            exec "$target" --web:"$PORT" -C "$ROOT"
        else
            exec "$target" --web -C "$ROOT"
        fi
    else
        if [ -n "$PORT" ]; then
            exec "$target" serve "$workdir_flag" "$ROOT" --port "$PORT"
        else
            exec "$target" serve "$workdir_flag" "$ROOT"
        fi
    fi
fi

say ""
say "Chạy:"
say "  harness                        # mở web UI (mặc định, bản mới)"
say "  harness --web:8787             # chọn cổng"
say "  harness --web:8787 mypass      # chọn cổng + mật khẩu cố định"
say "  harness serve -C \"$ROOT\"        # tương thích"
say "  harness run \"prompt...\""
