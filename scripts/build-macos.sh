#!/usr/bin/env bash
# Kayoiji.app をビルドし、Developer ID で署名して公証・staple する (インストールはしない)。
# できた .app は target/release/bundle/macos/Kayoiji.app に残る。scripts/install-macos.sh がこれを呼んでから入れ替える。
#
#   --ad-hoc  Cyberneura の証明書を持っていない時に使う。アドホック署名のままビルドし、公証しない。
#
# 公証の認証情報は、notarytool の Keychain のプロファイル (既定は cyberneura-notary。NOTARY_PROFILE で変える) から読む。
set -euo pipefail

cd "$(dirname "$0")/.."

# notarize-app.sh がこの証明書の署名を求めるので、環境変数では変えられないようにしてある。
sign_identity="Developer ID Application: Cyberneura K.K. (2YN5TLNQ9J)"
notary_profile="${NOTARY_PROFILE:-cyberneura-notary}"

mode=notarized
case "${1:-}" in
  "") ;;
  --ad-hoc) mode=ad-hoc ;;
  *)
    echo "Usage: bash scripts/build-macos.sh [--ad-hoc]" >&2
    exit 2
    ;;
esac

if [[ "$mode" == notarized ]]; then
  # 証明書か公証の認証情報が無ければ、数分かかるビルドの前に止める。
  # find-identity は ID が 0 個でも 0 で終わるので、grep で確かめる。
  if ! security find-identity -v -p codesigning | grep -F "\"$sign_identity\"" > /dev/null; then
    echo "キーチェーンに $sign_identity が無い。証明書を持っていない時は --ad-hoc を付ける。" >&2
    exit 1
  fi
  if ! xcrun notarytool history --keychain-profile "$notary_profile" --output-format json > /dev/null; then
    echo "公証の認証情報 (Keychain のプロファイル $notary_profile) が使えない。" >&2
    echo "xcrun notarytool store-credentials $notary_profile で保存するか、NOTARY_PROFILE で別のプロファイルを指定する。" >&2
    exit 1
  fi
fi

# 依存を足した変更を取り込んだだけでは node_modules が追いつかず、フロントエンドのビルドで止まる。
pnpm install --frozen-lockfile

for file in kayoiji.dict english.fst symbols.dict emoji.dict emoji.json; do
  if [[ ! -s "data/build/$file" ]]; then
    pnpm data
    break
  fi
done

# 言語モデルの補助プロセス。ソースより古いまま同梱しないように、毎回ビルドする。
pnpm helper

app="target/release/bundle/macos/Kayoiji.app"

(
  # 公証はビルドの後に Keychain の認証情報で 1 度だけ行う。Tauri には公証させず、シェルに残った証明書も読ませない。
  unset APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID APPLE_API_KEY APPLE_API_ISSUER APPLE_API_KEY_PATH \
    APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD
  # APPLE_SIGNING_IDENTITY は tauri.conf.json の signingIdentity より優先され、beforeBuildCommand のテキストパッドの
  # ビルドにも渡る。同梱するテキストパッドも同じ署名になる。
  if [[ "$mode" == notarized ]]; then
    export APPLE_SIGNING_IDENTITY="$sign_identity"
  else
    export APPLE_SIGNING_IDENTITY=-
  fi
  pnpm exec tauri build --bundles app
)
if [[ "$mode" == notarized ]]; then
  bash scripts/notarize-app.sh "$app" "$notary_profile"
fi
