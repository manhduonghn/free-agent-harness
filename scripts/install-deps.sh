#!/usr/bin/env bash
# install-deps.sh — cài thư viện/công cụ để `harness` chạy tốt.
#
#   curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/scripts/install-deps.sh | bash
#   curl -fsSL .../scripts/install-deps.sh | bash -s -- --full
#   bash scripts/install-deps.sh --check
#
# Mặc định (minimal) cài những thứ harness cần để chạy và gọi provider:
# TLS/CA, công cụ tải file, git, tar, unzip. Chế độ --full cài thêm toolchain
# Rust/Node/Go/Python và build tools để agent build/test được hầu hết repo.
#
# Cờ:
#   --minimal        chỉ gói runtime (mặc định)
#   --full           runtime + Rust + Node + Go + Python + build tools + ripgrep
#   --with-rust      thêm Rust (cargo/rustc)
#   --with-node      thêm Node.js/npm
#   --with-go        thêm Go
#   --with-python    thêm Python 3/pip
#   --with-build     thêm compiler, make, pkg-config, header openssl
#   --with-search    thêm ripgrep
#   --check          chỉ kiểm tra, không cài; exit 1 nếu thiếu gói bắt buộc
#   --dry-run        in lệnh sẽ chạy, không cài gì
#   --yes            không hỏi xác nhận (mặc định khi không có TTY)
#   --no-sudo        không dùng sudo (dùng khi đã là root/proot)
#   --no-update      bỏ bước cập nhật metadata của package manager
#   --doctor         chạy `harness doctor` sau khi cài nếu tìm thấy binary
#   -h, --help       trợ giúp
#
# Biến môi trường: HARNESS_DEPS_YES=1, HARNESS_DEPS_SUDO="doas",
# HARNESS_DEPS_NO_UPDATE=1, HARNESS_BIN=/duong/dan/harness.
#
# Script không đọc/eval nội dung từ mạng, không sửa file ngoài package manager;
# mọi lệnh cài đều được in ra trước khi chạy.

set -euo pipefail

REPO="${HARNESS_REPO:-manhduonghn/free-agent-harness}"

say() { printf '%s\n' "$*"; }
ok() { printf '  %s %s\n' "${GREEN:-}✔${RESET:-}" "$*"; }
warn() { printf '%s %s\n' "${YELLOW:-}!${RESET:-}" "$*" >&2; }
die() {
    printf '%s %s\n' "${RED:-}✖${RESET:-}" "$*" >&2
    exit 1
}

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

usage() {
    cat <<'EOF'
Cài thư viện/công cụ để harness hoạt động tốt.

Dùng:
  install-deps.sh [--minimal | --full | --with-...] [--check] [--dry-run]

  --minimal        chỉ gói runtime (mặc định)
  --full           runtime + Rust + Node + Go + Python + build tools + ripgrep
  --with-rust      thêm Rust (cargo/rustc)
  --with-node      thêm Node.js/npm
  --with-go        thêm Go
  --with-python    thêm Python 3/pip
  --with-build     thêm compiler, make, pkg-config, header openssl
  --with-search    thêm ripgrep
  --check          chỉ kiểm tra, không cài
  --dry-run        in lệnh sẽ chạy, không cài
  --yes            không hỏi xác nhận
  --no-sudo        không dùng sudo
  --no-update      bỏ cập nhật metadata package manager
  --doctor         chạy `harness doctor` sau khi cài
  -h, --help       trợ giúp

Ví dụ:
  # đủ để chạy harness + gọi model
  bash scripts/install-deps.sh

  # thêm toolchain để agent build/test repo Rust/Node/Go
  bash scripts/install-deps.sh --full

  # kiểm tra máy đã đủ chưa (không cài)
  bash scripts/install-deps.sh --check

  # chạy từ xa
  curl -fsSL https://raw.githubusercontent.com/manhduonghn/free-agent-harness/main/scripts/install-deps.sh | bash -s -- --full

Lưu ý: script cần quyền cài gói. Trên Termux không cần root; trên Debian/Fedora/
Arch/Alpine cần root hoặc sudo. Xem trước bằng --dry-run.
EOF
}

MODE="minimal"
DRY_RUN=0
CHECK=0
ASSUME_YES="${HARNESS_DEPS_YES:-0}"
NO_SUDO=0
NO_UPDATE="${HARNESS_DEPS_NO_UPDATE:-0}"
RUN_DOCTOR=0
SUDO_OVERRIDE="${HARNESS_DEPS_SUDO:-}"

want_rust=0
want_node=0
want_go=0
want_python=0
want_build=0
want_search=0

while [ "$#" -gt 0 ]; do
    case "$1" in
        --minimal)
            MODE="minimal"
            want_rust=0
            want_node=0
            want_go=0
            want_python=0
            want_build=0
            want_search=0
            ;;
        --full)
            MODE="full"
            want_rust=1
            want_node=1
            want_go=1
            want_python=1
            want_build=1
            want_search=1
            ;;
        --with-rust) want_rust=1 ;;
        --with-node) want_node=1 ;;
        --with-go) want_go=1 ;;
        --with-python) want_python=1 ;;
        --with-build) want_build=1 ;;
        --with-search) want_search=1 ;;
        --check) CHECK=1 ;;
        --dry-run) DRY_RUN=1 ;;
        --yes | -y) ASSUME_YES=1 ;;
        --no-sudo) NO_SUDO=1 ;;
        --no-update) NO_UPDATE=1 ;;
        --doctor) RUN_DOCTOR=1 ;;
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

os="$(uname -s 2>/dev/null || echo unknown)"
arch="$(uname -m 2>/dev/null || echo unknown)"

is_termux() {
    [ -n "${TERMUX_VERSION:-}" ] && return 0
    [ -n "${PREFIX:-}" ] && [ "$PREFIX" = "/data/data/com.termux/files/usr" ] && return 0
    [ -d /data/data/com.termux/files/usr ] && [ -x /data/data/com.termux/files/usr/bin/pkg ] && return 0
    return 1
}

pm=""
if is_termux && command -v pkg >/dev/null 2>&1; then
    pm="pkg"
else
    for candidate in apt-get dnf pacman apk zypper brew; do
        if command -v "$candidate" >/dev/null 2>&1; then
            pm="$candidate"
            break
        fi
    done
fi

case "$os" in
    Linux)
        if is_termux; then
            platform="Android/Termux ($arch)"
        else
            platform="Linux ($arch)"
        fi
        ;;
    Darwin) platform="macOS ($arch)" ;;
    *) platform="$os ($arch)" ;;
esac

if [ -z "$pm" ]; then
    warn "Không nhận diện được package manager (pkg/apt-get/dnf/pacman/apk/zypper/brew)."
    say "Script sẽ kiểm tra công cụ hiện có; nếu thiếu, cài thủ công theo hướng dẫn."
fi

# -- quyền cài ----------------------------------------------------------

uid="$(id -u 2>/dev/null || echo 1)"
needs_root=0
case "$pm" in
    apt-get | dnf | pacman | apk | zypper) needs_root=1 ;;
esac

SUDO=""
if [ "$needs_root" = 1 ] && [ "$uid" != "0" ] && [ "$NO_SUDO" != 1 ]; then
    if [ -n "$SUDO_OVERRIDE" ]; then
        SUDO="$SUDO_OVERRIDE"
    elif command -v sudo >/dev/null 2>&1; then
        SUDO="sudo"
    elif command -v doas >/dev/null 2>&1; then
        SUDO="doas"
    fi
fi

can_install=1
if [ "$needs_root" = 1 ] && [ "$uid" != "0" ] && [ "$NO_SUDO" != 1 ] && [ -z "$SUDO" ]; then
    can_install=0
fi

# -- kiểm tra công cụ ---------------------------------------------------

has() { command -v "$1" >/dev/null 2>&1; }
has_any() {
    for name in "$@"; do
        if has "$name"; then
            return 0
        fi
    done
    return 1
}

has_ca() {
    if [ -n "${SSL_CERT_FILE:-}" ] && [ -f "$SSL_CERT_FILE" ]; then
        return 0
    fi
    for file in \
        /etc/ssl/certs/ca-certificates.crt \
        /etc/pki/tls/certs/ca-bundle.crt \
        "/etc/ssl/cert.pem" \
        "${PREFIX:-}/etc/tls/cert.pem"; do
        [ -f "$file" ] && return 0
    done
    return 1
}

check_base() {
    has git && has tar && has unzip \
        && has_any curl wget openssl \
        && has_ca
}
check_rust() { has_any cargo rustc; }
check_node() { has_any node npm; }
check_go() { has go; }
check_python() { has_any python3 python; }
check_build() { has_any cc gcc clang && has make; }
check_search() { has rg; }

add_pkg() {
    local pkg="$1"
    case " $PKGS " in
        *" $pkg "*) ;;
        *) PKGS="${PKGS:+$PKGS }$pkg" ;;
    esac
}

# Gói theo package manager. Tên khác nhau giữa các distro nên map tường minh.
add_base_pkgs() {
    [ -n "$pm" ] || return 0
    case "$pm" in
        pkg) PKGS="$PKGS git curl wget openssl ca-certificates tar unzip" ;;
        apt-get) PKGS="$PKGS git curl wget openssl ca-certificates tar unzip" ;;
        dnf) PKGS="$PKGS git curl wget openssl ca-certificates tar unzip" ;;
        pacman) PKGS="$PKGS git curl wget openssl ca-certificates tar unzip" ;;
        apk) PKGS="$PKGS git curl wget openssl ca-certificates tar unzip" ;;
        zypper) PKGS="$PKGS git curl wget openssl ca-certificates tar unzip" ;;
        brew) PKGS="$PKGS git curl wget openssl ca-certificates unzip" ;;
    esac
}

add_rust_pkgs() {
    [ -n "$pm" ] || return 0
    case "$pm" in
        apt-get) PKGS="$PKGS cargo rustc" ;;
        dnf) PKGS="$PKGS cargo rust" ;;
        apk) PKGS="$PKGS cargo rust" ;;
        *) PKGS="$PKGS rust" ;;
    esac
}

add_node_pkgs() {
    [ -n "$pm" ] || return 0
    case "$pm" in
        pkg) PKGS="$PKGS nodejs" ;;
        brew) PKGS="$PKGS node" ;;
        *) PKGS="$PKGS nodejs npm" ;;
    esac
}

add_go_pkgs() {
    [ -n "$pm" ] || return 0
    case "$pm" in
        apt-get) PKGS="$PKGS golang-go" ;;
        pkg | dnf) PKGS="$PKGS golang" ;;
        *) PKGS="$PKGS go" ;;
    esac
}

add_python_pkgs() {
    [ -n "$pm" ] || return 0
    case "$pm" in
        pkg) PKGS="$PKGS python" ;;
        apt-get) PKGS="$PKGS python3 python3-pip" ;;
        dnf) PKGS="$PKGS python3 python3-pip" ;;
        pacman) PKGS="$PKGS python python-pip" ;;
        apk) PKGS="$PKGS python3 py3-pip" ;;
        zypper) PKGS="$PKGS python3 python3-pip" ;;
        brew) PKGS="$PKGS python" ;;
    esac
}

add_build_pkgs() {
    [ -n "$pm" ] || return 0
    case "$pm" in
        pkg) PKGS="$PKGS clang make pkg-config openssl" ;;
        apt-get) PKGS="$PKGS build-essential pkg-config libssl-dev" ;;
        dnf) PKGS="$PKGS gcc gcc-c++ make pkgconf-pkg-config openssl-devel" ;;
        pacman) PKGS="$PKGS base-devel pkgconf openssl" ;;
        apk) PKGS="$PKGS build-base pkgconf openssl-dev" ;;
        zypper) PKGS="$PKGS gcc gcc-c++ make pkg-config libopenssl-devel" ;;
        brew) PKGS="$PKGS pkg-config openssl@3" ;;
    esac
}

add_search_pkgs() {
    [ -n "$pm" ] || return 0
    case "$pm" in
        *) PKGS="$PKGS ripgrep" ;;
    esac
}

PKGS=""
need_base=0
need_rust=0
need_node=0
need_go=0
need_python=0
need_build=0
need_search=0

if ! check_base; then
    need_base=1
    add_base_pkgs
fi
if [ "$want_rust" = 1 ] && ! check_rust; then
    need_rust=1
    add_rust_pkgs
fi
if [ "$want_node" = 1 ] && ! check_node; then
    need_node=1
    add_node_pkgs
fi
if [ "$want_go" = 1 ] && ! check_go; then
    need_go=1
    add_go_pkgs
fi
if [ "$want_python" = 1 ] && ! check_python; then
    need_python=1
    add_python_pkgs
fi
if [ "$want_build" = 1 ] && ! check_build; then
    need_build=1
    add_build_pkgs
fi
if [ "$want_search" = 1 ] && ! check_search; then
    need_search=1
    add_search_pkgs
fi

PKGS="${PKGS# }"

if [ "$MODE" = "minimal" ] && { [ "$want_rust" = 1 ] || [ "$want_node" = 1 ] || [ "$want_go" = 1 ] || [ "$want_python" = 1 ] || [ "$want_build" = 1 ] || [ "$want_search" = 1 ]; }; then
    MODE="custom"
fi

# -- in kế hoạch --------------------------------------------------------

run_harness_doctor() {
    local bin="${HARNESS_BIN:-}"
    if [ -z "$bin" ]; then
        bin="$(command -v harness 2>/dev/null || command -v harness-host 2>/dev/null || true)"
    fi
    if [ -n "$bin" ] && [ -x "$bin" ]; then
        say ""
        say "${DIM:-}$bin doctor${RESET:-}"
        "$bin" doctor || warn "harness doctor trả mã lỗi."
    else
        warn "không tìm thấy binary harness; bỏ qua --doctor."
    fi
}

say "${BOLD}Free Agent Harness — cài phụ thuộc${RESET}"
say "  nền tảng      : $platform"
say "  package manager: ${pm:-(không có)}"
say "  chế độ        : $MODE"
say ""

report_group() { # tên, trạng thái (0 = đủ)
    local name="$1"
    local missing="$2"
    if [ "$missing" = 0 ]; then
        ok "$name: đã có"
    else
        printf '%s %s\n' "${YELLOW:-}!${RESET:-}" "$name: còn thiếu"
    fi
}

have_missing=0
for flag in "$need_base" "$need_rust" "$need_node" "$need_go" "$need_python" "$need_build" "$need_search"; do
    if [ "$flag" = 1 ]; then
        have_missing=1
    fi
done

if [ -z "$PKGS" ]; then
    if [ "$have_missing" = 1 ]; then
        report_group "runtime" "$need_base"
        if [ "$want_rust" = 1 ]; then report_group "Rust" "$need_rust"; fi
        if [ "$want_node" = 1 ]; then report_group "Node.js" "$need_node"; fi
        if [ "$want_go" = 1 ]; then report_group "Go" "$need_go"; fi
        if [ "$want_python" = 1 ]; then report_group "Python" "$need_python"; fi
        if [ "$want_build" = 1 ]; then report_group "build tools" "$need_build"; fi
        if [ "$want_search" = 1 ]; then report_group "ripgrep" "$need_search"; fi
        say ""
        if [ -z "$pm" ]; then
            warn "Không có package manager để tự cài. Cài thủ công: git curl openssl ca-certificates tar unzip."
            say "Windows: tải .zip từ https://github.com/$REPO/releases/latest"
        else
            warn "Không map được gói cần thiết cho $pm."
        fi
        exit 1
    fi
    say "${GREEN:-}${BOLD:-}Mọi công cụ cần thiết đã có.${RESET:-}"
    check_base && ok "runtime (git, tar, unzip, openssl, curl/wget, CA)"
    if [ "$want_rust" = 1 ]; then ok "Rust"; fi
    if [ "$want_node" = 1 ]; then ok "Node.js"; fi
    if [ "$want_go" = 1 ]; then ok "Go"; fi
    if [ "$want_python" = 1 ]; then ok "Python"; fi
    if [ "$want_build" = 1 ]; then ok "build tools"; fi
    if [ "$want_search" = 1 ]; then ok "ripgrep"; fi
    if [ "$RUN_DOCTOR" = 1 ]; then run_harness_doctor; fi
    exit 0
else
    report_group "runtime" "$need_base"
    if [ "$want_rust" = 1 ]; then report_group "Rust" "$need_rust"; fi
    if [ "$want_node" = 1 ]; then report_group "Node.js" "$need_node"; fi
    if [ "$want_go" = 1 ]; then report_group "Go" "$need_go"; fi
    if [ "$want_python" = 1 ]; then report_group "Python" "$need_python"; fi
    if [ "$want_build" = 1 ]; then report_group "build tools" "$need_build"; fi
    if [ "$want_search" = 1 ]; then report_group "ripgrep" "$need_search"; fi
    say ""
    say "Sẽ cài: ${BOLD}$PKGS${RESET}"
fi

if [ "$CHECK" = 1 ]; then
    say ""
    say "Chạy lại không có --check để cài."
    exit 1
fi

if [ "$can_install" != 1 ] && [ "$DRY_RUN" != 1 ]; then
    say ""
    die "cần quyền root để cài gói. Chạy lại bằng root, cài sudo, hoặc dùng --dry-run để xem lệnh."
fi

if [ "$ASSUME_YES" != 1 ] && [ -t 0 ]; then
    printf 'Tiếp tục cài? [Y/n] '
    read -r answer || answer=""
    case "$answer" in
        n | N | no | No | NO) say "Đã huỷ."; exit 0 ;;
    esac
fi

run_cmd() {
    if [ "$DRY_RUN" = 1 ]; then
        printf '  %s\n' "$*"
        return 0
    fi
    "$@"
}

update_metadata() {
    [ "$NO_UPDATE" = 1 ] && return 0
    if [ "$DRY_RUN" = 1 ]; then
        case "$pm" in
            pkg) say "  pkg update -y" ;;
            apt-get) say "  $SUDO apt-get update" ;;
            pacman) say "  $SUDO pacman -Sy --noconfirm" ;;
            apk) say "  $SUDO apk update" ;;
        esac
        return 0
    fi
    case "$pm" in
        pkg)
            # `pkg update` có thể hỏi; -y giữ script không treo.
            pkg update -y >/dev/null 2>&1 || warn "pkg update thất bại, vẫn thử cài."
            ;;
        apt-get)
            $SUDO apt-get update || warn "apt-get update thất bại, vẫn thử cài."
            ;;
        pacman)
            # Đồng bộ DB để tìm gói mới; --needed tránh cài lại gói đã có.
            $SUDO pacman -Sy --noconfirm || warn "pacman -Sy thất bại, vẫn thử cài."
            ;;
        apk)
            $SUDO apk update || warn "apk update thất bại, vẫn thử cài."
            ;;
        dnf | zypper | brew)
            # Các pm này tự refresh metadata khi cài.
            ;;
    esac
}

install_packages() {
    local list="$1"
    case "$pm" in
        pkg)
            # shellcheck disable=SC2086
            run_cmd pkg install -y $list
            ;;
        apt-get)
            # shellcheck disable=SC2086
            run_cmd $SUDO apt-get install -y $list
            ;;
        dnf)
            # shellcheck disable=SC2086
            run_cmd $SUDO dnf install -y $list
            ;;
        pacman)
            # shellcheck disable=SC2086
            run_cmd $SUDO pacman -S --needed --noconfirm $list
            ;;
        apk)
            # shellcheck disable=SC2086
            run_cmd $SUDO apk add --no-cache $list
            ;;
        zypper)
            # shellcheck disable=SC2086
            run_cmd $SUDO zypper install -y $list
            ;;
        brew)
            # shellcheck disable=SC2086
            run_cmd brew install $list
            ;;
        *)
            die "package manager không hỗ trợ: $pm"
            ;;
    esac
}

say ""
say "${DIM:-}Đang cài gói...${RESET:-}"
update_metadata
install_ok=1
install_packages "$PKGS" || install_ok=0

if [ "$DRY_RUN" = 1 ]; then
    say ""
    say "Dry-run: chưa cài gì. Bỏ --dry-run để chạy thật."
    exit 0
fi

if [ "$install_ok" != 1 ]; then
    warn "Một số gói cài thất bại (có thể do tên gói khác trên distro này)."
    warn "Xem lệnh và cài thủ công phần còn thiếu ở phần kiểm tra bên dưới."
fi

# -- kiểm tra lại -------------------------------------------------------

say ""
say "${BOLD}Kiểm tra sau khi cài${RESET}"

missing=0
check_cmd() { # tên hiển thị, lệnh...
    local label="$1"
    shift
    if has_any "$@"; then
        ok "$label"
    else
        warn "$label: chưa có (${*})"
        missing=1
    fi
}

check_any_of() { # tên hiển thị, lệnh...
    local label="$1"
    shift
    if has_any "$@"; then
        ok "$label"
    else
        warn "$label: chưa có (${*})"
        missing=1
    fi
}

check_any_of "transport" curl wget openssl
check_cmd "git" git
check_cmd "tar" tar
check_cmd "unzip" unzip
if has_ca; then
    ok "CA certificates"
else
    warn "CA certificates: không tìm thấy bundle (đặt SSL_CERT_FILE nếu cần)"
    missing=1
fi
if [ "$want_rust" = 1 ]; then check_any_of "Rust" cargo rustc; fi
if [ "$want_node" = 1 ]; then check_any_of "Node.js" node npm; fi
if [ "$want_go" = 1 ]; then check_cmd "Go" go; fi
if [ "$want_python" = 1 ]; then check_any_of "Python" python3 python; fi
if [ "$want_build" = 1 ]; then check_any_of "compiler" cc gcc clang; fi
if [ "$want_build" = 1 ]; then check_cmd "make" make; fi
if [ "$want_search" = 1 ]; then check_cmd "ripgrep" rg; fi

if [ "$RUN_DOCTOR" = 1 ]; then
    run_harness_doctor
fi

say ""
if [ "$missing" = 0 ]; then
    say "${GREEN:-}${BOLD:-}Xong: các công cụ đã chọn đều sẵn sàng.${RESET:-}"
    exit 0
fi

warn "Còn thiếu một số công cụ. Thử cài thủ công:"
case "$pm" in
    pkg) say "  pkg install $PKGS" ;;
    apt-get) say "  $SUDO apt-get install -y $PKGS" ;;
    dnf) say "  $SUDO dnf install -y $PKGS" ;;
    pacman) say "  $SUDO pacman -S --needed $PKGS" ;;
    apk) say "  $SUDO apk add $PKGS" ;;
    zypper) say "  $SUDO zypper install -y $PKGS" ;;
    brew) say "  brew install $PKGS" ;;
    "") say "  cài thủ công: git curl wget openssl ca-certificates tar unzip" ;;
esac
exit 1
