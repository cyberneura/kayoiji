#!/usr/bin/env bash
# 変換の先頭の候補を言語モデルで選び直す補助プロセス (crates/kayoiji-zenz) をビルドする。
# アプリには実行ファイルとして同梱する (tauri.conf.json の externalBin)。同梱するファイルの名前には、
# ビルド先のターゲットの名前を付ける決まりになっている。
set -euo pipefail
cd "$(dirname "$0")/.."

target="$(rustc -vV | sed -n 's/^host: //p')"
mkdir -p data/build

# llama.cpp を C++ のソースからビルドするので、初回は数分かかる (CMake が要る)。
cargo build --release --locked -p kayoiji-zenz
cp target/release/kayoiji-zenz "data/build/kayoiji-zenz-$target"
echo "data/build/kayoiji-zenz-$target"
