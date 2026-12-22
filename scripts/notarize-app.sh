#!/usr/bin/env bash
# Developer ID で署名した .app を、notarytool が Keychain に保存した認証情報で公証し、結果を staple する。
set -euo pipefail

if [[ "$#" -ne 2 ]]; then
  echo "Usage: bash scripts/notarize-app.sh <app-path> <keychain-profile>" >&2
  exit 2
fi

app_dir="$(CDPATH= cd -- "$(dirname "$1")" && pwd)"
app="$app_dir/$(basename "$1")"
profile="$2"
[[ -d "$app/Contents" ]] || { echo "App bundle not found: $app" >&2; exit 1; }
# 同梱したテキストパッドと補助プロセスの署名が壊れていると公証で弾かれるので、アップロードの前に手元で確かめる。
codesign --verify --deep --strict "$app"
signature="$(codesign -dv --verbose=4 "$app" 2>&1)"
if ! [[ "$signature" == *'Authority=Developer ID Application: Cyberneura K.K. (2YN5TLNQ9J)'* &&
        "$signature" == *'TeamIdentifier=2YN5TLNQ9J'* && "$signature" == *'(runtime)'* ]]; then
  echo "Cyberneura Developer ID signature with hardened runtime is required." >&2
  exit 1
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/kayoiji-notarize.XXXXXX")"
trap 'rm -rf "$work"' EXIT
ditto -c -k --keepParent "$app" "$work/app.zip"
submit_status=0
xcrun notarytool submit "$work/app.zip" --keychain-profile "$profile" \
  --wait --output-format json > "$work/result.json" || submit_status=$?
cat "$work/result.json"
echo
if [[ "$submit_status" -ne 0 ]] || ! python3 -c \
  'import json,sys; sys.exit(json.load(open(sys.argv[1])).get("status") != "Accepted")' \
  "$work/result.json"; then
  # 弾かれた理由は公証のログにある。
  id="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("id", ""))' "$work/result.json" 2>/dev/null || true)"
  if [[ -n "$id" ]]; then
    xcrun notarytool log "$id" --keychain-profile "$profile" || true
  fi
  echo "Notarization did not complete successfully; the app was not stapled." >&2
  exit 1
fi
xcrun stapler staple "$app"
xcrun stapler validate "$app"
spctl --assess --type execute --verbose=2 "$app"
