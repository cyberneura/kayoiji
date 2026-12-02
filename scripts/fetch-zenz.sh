#!/usr/bin/env bash
# ニューラルかな漢字変換のモデル (zenz) と、その評価データ (AJIMEE-Bench) を data/raw に取得する。
# `kayoiji-cli zenz` (feature `zenz`) が使う。辞書のビルドには要らないので、fetch-data.sh とは分けてある。
# どちらもコミットしない。モデルは CC BY-SA 4.0、評価データは CC BY-SA 3.0。
set -euo pipefail

cd "$(dirname "$0")/.."

# 取得し直しても同じものになるように、リビジョンを固定し、モデルは SHA-256 も確かめる。
AJIMEE_SHA=401666cd56d1a570c2021798b64b6da4396bfd45
SMALL_REVISION=ef3e66e3665fe6a19598e6578e9b88a994b647fd
SMALL_SHA256=29c223d4c23327b80fd13ebb5ab2555057a46317997d5da391584ffbef0db673
XSMALL_REVISION=42cab8392a3727d1cf80932cf2275b7d523fbb9f
XSMALL_SHA256=00c64b3d318045a708d0cad5434faccab10f5481a49e6362864551fd0995fa58

matches() {
  echo "$2  $1" | shasum -a 256 -c - >/dev/null 2>&1
}

fetch() {
  local url="$1" dest="$2" sha256="${3:-}"
  if [[ -s "$dest" ]]; then
    # 前の版や壊れたファイルが残っていたら、取得し直す。
    if [[ -z "$sha256" ]] || matches "$dest" "$sha256"; then
      return
    fi
    echo "refetch $dest (the SHA-256 does not match)"
  fi
  mkdir -p "$(dirname "$dest")"
  echo "fetch $url"
  curl -fsSL --retry 3 --connect-timeout 20 --speed-limit 1024 --speed-time 30 --max-time 1800 -o "$dest.part" "$url"
  if [[ -n "$sha256" ]] && ! matches "$dest.part" "$sha256"; then
    rm -f "$dest.part"
    echo "error: $dest does not match the expected SHA-256" >&2
    exit 1
  fi
  mv "$dest.part" "$dest"
}

fetch "https://raw.githubusercontent.com/azooKey/AJIMEE-Bench/${AJIMEE_SHA}/JWTD_v2/v1/evaluation_items.json" \
  "data/raw/ajimee/evaluation_items.json"
fetch "https://raw.githubusercontent.com/azooKey/AJIMEE-Bench/${AJIMEE_SHA}/README.md" "data/raw/ajimee/README.md"

fetch "https://huggingface.co/Miwa-Keita/zenz-v3.2-small-gguf/resolve/${SMALL_REVISION}/ggml-model-Q5_K_M.gguf" \
  "data/raw/zenz/zenz-v3.2-small.gguf" "$SMALL_SHA256"
fetch "https://huggingface.co/Miwa-Keita/zenz-v3.2-xsmall-gguf/resolve/${XSMALL_REVISION}/ggml-model-Q5_K_M.gguf" \
  "data/raw/zenz/zenz-v3.2-xsmall.gguf" "$XSMALL_SHA256"

echo "done: data/raw/ajimee, data/raw/zenz"
