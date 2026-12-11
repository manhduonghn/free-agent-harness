#!/usr/bin/env bash
# Linker driver cho Android/Termux (bionic).
#
# Vì sao cần script này: trong một số môi trường Android, mọi tiến trình
# được chạy qua linker64 của hệ thống, nên `clang` tưởng `/proc/self/exe` là
# linker64 và gọi sai tiến trình `-cc1`. Script gọi thẳng `ld.lld` với CRT/lib
# của Termux, bỏ các cờ chỉ dành cho driver cc.
#
# Dùng:
#   CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$PWD/rust/scripts/android-linker.sh" \
#     cargo test -p harness-host
#
# Biến môi trường: PREFIX (bắt buộc), LLD (mặc định $PREFIX/bin/ld.lld).
set -euo pipefail

prefix="${PREFIX:-${ANDROID_PREFIX:-}}"
if [ -z "$prefix" ]; then
    echo "android-linker: thiếu PREFIX (ví dụ /data/data/<package>/files/usr)" >&2
    exit 2
fi

lld="${LLD:-$prefix/bin/ld.lld}"
crt_begin="$prefix/lib/crtbegin_dynamic.o"
crt_end="$prefix/lib/crtend_android.o"
for required in "$lld" "$crt_begin" "$crt_end"; do
    if [ ! -e "$required" ]; then
        echo "android-linker: thiếu $required (cài: pkg install rust clang)" >&2
        exit 2
    fi
done

args=()
for arg in "$@"; do
    case "$arg" in
        # Cờ của driver cc, lld không hiểu.
        -nodefaultlibs) ;;
        # rustc bọc cờ linker trong -Wl,; bung ra cho lld.
        -Wl,*)
            IFS=',' read -r -a parts <<< "${arg#-Wl,}"
            args+=("${parts[@]}")
            ;;
        *) args+=("$arg") ;;
    esac
done

exec "$lld" \
    -pie -EL -m aarch64linux \
    --sysroot="$prefix" \
    --dynamic-linker /system/bin/linker64 \
    --eh-frame-hdr --hash-style=gnu --fix-cortex-a53-843419 \
    -z now -z relro \
    -L"$prefix/lib" -L/system/lib64 \
    "$crt_begin" \
    "${args[@]}" \
    "$crt_end" \
    -l:libunwind.a -ldl -lm -lc
