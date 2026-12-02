#!/usr/bin/env bash
# 補助プロセスをビルドする。英文チェック (helper/english-check.swift) と、変換の先頭の候補を言語モデルで
# 選び直すもの (crates/kayoiji-zenz)。
# アプリには実行ファイルとして同梱する (tauri.conf.json の externalBin)。同梱するファイルの名前には、
# ビルド先のターゲットの名前を付ける決まりになっている。
set -euo pipefail
cd "$(dirname "$0")/.."

target="$(rustc -vV | sed -n 's/^host: //p')"
mkdir -p data/build
swiftc -O -o "data/build/english-check-$target" helper/english-check.swift
echo "data/build/english-check-$target"

# llama.cpp を C++ のソースからビルドするので、初回は数分かかる (CMake が要る)。
cargo build --release --locked -p kayoiji-zenz
cp target/release/kayoiji-zenz "data/build/kayoiji-zenz-$target"
echo "data/build/kayoiji-zenz-$target"
