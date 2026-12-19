#!/bin/sh
# macOS のアプリアイコン (src-tauri/icons の icon.icns、Assets.car、IconInfo.plist) を scripts/make-icon.swift から作り、
# src-tauri/icons/macos の 1024px の画像も書き直す。`pnpm tauri icon` は icon.icns を小さいスロットにも余白がある
# 小さい順のものに上書きするので、その後にはこれを実行し直す。
# 使い方: ICON_SKILL=<app-icon-sizing スキルのディレクトリ> scripts/build-macos-icon.sh [verify]
set -eu

cd "$(dirname "$0")/.."
: "${ICON_SKILL:?Set ICON_SKILL to the app-icon-sizing skill directory.}"
work_dir="$(mktemp -d)"
trap 'rm -rf "$work_dir"' EXIT
trap 'exit 1' HUP INT TERM
iconset="$work_dir/AppIcon.iconset"

swift scripts/make-icon.swift "$iconset" src-tauri/icons/macos

# ImageIO は PNG に ICC プロファイルを付ける。macos-icon.swift は sRGB チャンクを求め、gAMA が混ざると
# 1Password などのデコーダーが背景を明るく描く。
python3 - "$iconset" src-tauri/icons/macos <<'PY'
import pathlib, struct, sys, zlib

SIGNATURE = b"\x89PNG\r\n\x1a\n"
for folder in sys.argv[1:]:
    for path in sorted(pathlib.Path(folder).glob("*.png")):
        data = path.read_bytes()
        assert data[:8] == SIGNATURE, path
        out, offset = [SIGNATURE], 8
        while offset < len(data):
            (length,) = struct.unpack(">I", data[offset:offset + 4])
            kind = data[offset + 4:offset + 8]
            chunk = data[offset:offset + 12 + length]
            offset += 12 + length
            if kind in (b"sRGB", b"gAMA", b"iCCP", b"cHRM"):
                continue
            out.append(chunk)
            if kind == b"IHDR":
                body = b"sRGB\x00"
                out.append(struct.pack(">I", 1) + body + struct.pack(">I", zlib.crc32(body)))
        path.write_bytes(b"".join(out))
PY

swift "$ICON_SKILL/scripts/macos-icon.swift" "${1:-build}" "$iconset" src-tauri/icons AppIcon
