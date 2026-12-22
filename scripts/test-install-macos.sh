#!/usr/bin/env bash
# install-macos.sh の入れ替えの部分を、スクラッチのディレクトリと偽の道具で確かめる。
#
# ビルド (pnpm、cargo)、署名と公証 (security、codesign、xcrun、spctl)、OS への登録 (swiftc が作る input-source)、
# プロセスの停止と起動 (pkill、open)、sudo を偽物に差し替えるので、入っている Kayoiji にも OS の入力ソースにも、
# Apple の公証にも触らない。管理者の権限で置く道 (sudo) は、ここでは通らない。
set -euo pipefail

cd "$(dirname "$0")/.."

app="target/release/bundle/macos/Kayoiji.app"
if [[ ! -d "$app" ]]; then
  echo "$app が無い。先に pnpm tauri build --bundles app でビルドする。" >&2
  exit 1
fi

work="$(mktemp -d)"
trap 'chmod -R u+w "$work" 2>/dev/null; rm -rf "$work"' EXIT
mkdir "$work/bin"

# tauri のビルドでは、署名に使う ID と、Tauri に公証させないための環境 (APPLE_ID が無い) を記録する。
cat > "$work/bin/pnpm" <<'STUB'
#!/bin/sh
echo "pnpm $*" >> "$FAKE_LOG"
if [ "$1 $2" = "exec tauri" ]; then
  echo "signing identity: ${APPLE_SIGNING_IDENTITY:-none}, APPLE_ID: ${APPLE_ID:-none}" >> "$FAKE_LOG"
fi
exit "${FAKE_BUILD_STATUS:-0}"
STUB
cat > "$work/bin/security" <<'STUB'
#!/bin/sh
[ "${FAKE_NO_IDENTITY:-0}" = 1 ] && exit 0
echo '  1) 0000000000000000000000000000000000000000 "Developer ID Application: Cyberneura K.K. (2YN5TLNQ9J)"'
exit 0
STUB
# 署名を表示する時 (-dv) は、公証に出せる署名の形を出す。
cat > "$work/bin/codesign" <<'STUB'
#!/bin/sh
case " $* " in
  *" -dv "*)
    echo 'Authority=Developer ID Application: Cyberneura K.K. (2YN5TLNQ9J)' >&2
    echo 'TeamIdentifier=2YN5TLNQ9J' >&2
    echo 'CodeDirectory v=20500 size=1 flags=0x10000(runtime) hashes=1+1 location=embedded' >&2
    ;;
esac
exit 0
STUB
# staple の確かめは、その前に staple していなければ失敗する。インストール先に置いたコピー (Kayoiji.app.new) の
# 確かめだけを、失敗させることもできる。
cat > "$work/bin/xcrun" <<'STUB'
#!/bin/sh
echo "xcrun $*" >> "$FAKE_LOG"
case "$1 $2" in
  "notarytool history") exit "${FAKE_NOTARY_STATUS:-0}" ;;
  "notarytool submit") echo '{"id": "0", "status": "Accepted"}' ;;
  "stapler staple") : > "$FAKE_LOG.stapled" ;;
  "stapler validate")
    [ -e "$FAKE_LOG.stapled" ] || exit 1
    for last; do :; done
    case "$last" in
      *.new) exit "${FAKE_STAGED_VALIDATE_STATUS:-0}" ;;
    esac
    ;;
esac
exit 0
STUB
cat > "$work/bin/spctl" <<'STUB'
#!/bin/sh
exit 0
STUB
cat > "$work/bin/cargo" <<'STUB'
#!/bin/sh
exit 0
STUB
# 止める相手が偽の古いプロセスなら、1 秒遅れて止める (終了に時間が掛かるプロセスの代わり)。
cat > "$work/bin/pkill" <<'STUB'
#!/bin/sh
if [ -n "${FAKE_OLD_PROCESS:-}" ] && [ "$2" = "$FAKE_OLD_PROCESS" ]; then
  (sleep 1; /usr/bin/pkill -f "$FAKE_OLD_PROCESS") > /dev/null 2>&1 &
fi
exit 0
STUB
cat > "$work/bin/open" <<'STUB'
#!/bin/sh
echo "open $*" >> "$FAKE_LOG"
if [ -n "${FAKE_OLD_PROCESS:-}" ] && pgrep -f "$FAKE_OLD_PROCESS" > /dev/null; then
  echo "started while the old process was running" >> "$FAKE_LOG"
fi
exit 0
STUB
cat > "$work/bin/sudo" <<'STUB'
#!/bin/sh
echo "sudo $*" >> "$FAKE_LOG"
exit 1
STUB
cat > "$work/bin/ditto" <<'STUB'
#!/bin/sh
[ "${FAKE_DITTO_FAILS:-0}" = 1 ] && exit 1
exec /usr/bin/ditto "$@"
STUB
# swiftc の代わりに、偽の input-source を出力先に置く。
cat > "$work/bin/swiftc" <<'STUB'
#!/bin/sh
while [ $# -gt 0 ]; do
  if [ "$1" = "-o" ]; then out="$2"; fi
  shift
done
cat > "$out" <<'TOOL'
#!/bin/sh
echo "tool $*" >> "$FAKE_LOG"
case "$1" in
  state)
    [ "${FAKE_ENABLED:-1}" = 1 ] && echo enabled
    exit 0
    ;;
  register)
    # 入れ替えの登録を 1 度だけ中断する。元に戻す時の登録では、中断しない。
    if [ "${FAKE_REGISTER_INTERRUPTS:-0}" = 1 ] && [ ! -e "$FAKE_LOG.interrupted" ]; then
      : > "$FAKE_LOG.interrupted"
      kill -INT "$PPID"
      exit 1
    fi
    [ "${FAKE_REGISTER_FAILS:-0}" = 1 ] && [ ! -e "$FAKE_LOG.failed" ] && { : > "$FAKE_LOG.failed"; exit 1; }
    exit 0
    ;;
  enable) exit "${FAKE_ENABLE_STATUS:-0}" ;;
esac
TOOL
chmod +x "$out"
STUB
chmod +x "$work/bin/"*

failures=0
system=""
user=""

# 場面の名前と、インストール先・ユーザーごとの場所に初めに置くもの (none、app、backup) を受け取って、スクリプトを動かす。
# INSTALL_OPTION (既定は --ad-hoc) をスクリプトに渡す。空にすると、公証する道を通る。
run() {
  local name="$1" system_state="$2" user_state="$3"
  local option=("${INSTALL_OPTION---ad-hoc}")
  [[ -n "${option[0]}" ]] || option=()
  local root="$work/$name"
  system="$root/Library/Input Methods"
  user="$root/home/Library/Input Methods"
  mkdir -p "$system" "$user"
  place "$system" "$system_state" OLD-SYSTEM
  place "$user" "$user_state" OLD-USER
  export FAKE_LOG="$root/log"
  : > "$FAKE_LOG"
  status=0
  KAYOIJI_INSTALL_ROOT="$root" PATH="$work/bin:$PATH" \
    bash scripts/install-macos.sh ${option[@]+"${option[@]}"} > "$root/output" 2>&1 || status=$?
  current="$name"
}

place() {
  local directory="$1" state="$2" mark="$3" target=""
  case "$state" in
    app) target="$directory/Kayoiji.app" ;;
    backup) target="$directory/Kayoiji.app.old" ;;
    none) return ;;
  esac
  mkdir -p "$target/Contents"
  echo "$mark" > "$target/MARK"
}

# その場所にある版: NEW (今回入れた版)、OLD-SYSTEM、OLD-USER、none。
version() {
  if [[ -f "$1/Kayoiji.app/MARK" ]]; then
    cat "$1/Kayoiji.app/MARK"
  elif [[ -f "$1/Kayoiji.app/Contents/Info.plist" ]]; then
    echo NEW
  else
    echo none
  fi
}

expect() {
  local what="$1" actual="$2" wanted="$3"
  if [[ "$actual" != "$wanted" ]]; then
    echo "FAIL $current: $what is $actual, expected $wanted" >&2
    failures=$((failures + 1))
  fi
}

# 終了コード、インストール先の版、ユーザーごとの場所の版を確かめる。退避や作りかけの残りと、sudo の呼び出しが無いことも確かめる。
expect_result() {
  expect "exit status" "$status" "$1"
  expect "the system location" "$(version "$system")" "$2"
  expect "the user location" "$(version "$user")" "$3"
  expect "leftovers" "$(cd "$work/$current" && find . -name 'Kayoiji.app.*' | sort | tr '\n' ' ')" ""
  expect "sudo calls" "$(grep -c '^sudo' "$FAKE_LOG" || true)" 0
}

# 入力ソースに追加していない間は、起動しない。
FAKE_ENABLED=0 run first-install none none
expect_result 0 NEW none
expect "signing" "$(grep '^signing identity' "$FAKE_LOG")" "signing identity: -, APPLE_ID: none"
expect "notarized" "$(grep -c '^xcrun notarytool' "$FAKE_LOG" || true)" 0
expect "started versions" "$(grep -c '^open ' "$FAKE_LOG" || true)" 0

# 入れ替えた版は、起動しておく。置き場所を移した後は、前から動いているアプリが起動できない。
run replace app none
expect_result 0 NEW none
expect "started versions" "$(grep -c '^open ' "$FAKE_LOG" || true)" 1

# 止めた古い版のプロセスが消えるまで、新しい版を起動しない。ユーザーごとの場所から起動したプロセスを、古い版の代わりにする。
old_process="$work/from-user-location/home/Library/Input Methods/Kayoiji.app/Contents/MacOS/"
mkdir -p "$old_process"
printf '#!/bin/sh\nwhile :; do sleep 0.2; done\n' > "${old_process}kayoiji"
chmod +x "${old_process}kayoiji"
"${old_process}kayoiji" 2> /dev/null &
old_pid=$!
# 止められた時の知らせを、テストの出力に出さない。
disown "$old_pid"
FAKE_OLD_PROCESS="$old_process" run from-user-location none app
expect "the old process" "$(kill -0 "$old_pid" 2>/dev/null && echo running || echo gone)" gone
kill "$old_pid" 2>/dev/null || true
expect_result 0 NEW none
expect "starts while the old process was running" "$(grep -c '^started while' "$FAKE_LOG" || true)" 0

run both-locations app app
expect_result 0 NEW none

FAKE_REGISTER_FAILS=1 run register-fails app app
expect_result 1 OLD-SYSTEM OLD-USER

FAKE_REGISTER_FAILS=1 run register-fails-on-first-install none none
expect_result 1 none none

FAKE_ENABLE_STATUS=1 run enable-fails app app
expect_result 1 OLD-SYSTEM OLD-USER

FAKE_ENABLE_STATUS=2 run enable-needs-login app app
expect_result 2 NEW none

FAKE_REGISTER_INTERRUPTS=1 run interrupted app app
expect_result 130 OLD-SYSTEM OLD-USER

# 前の実行が退避の後で止まった状態から始めて、今回はコピーで失敗する。退避した版が、元の場所に戻っている。
FAKE_DITTO_FAILS=1 run copy-fails-after-an-interrupted-run backup backup
expect_result 1 OLD-SYSTEM OLD-USER

# ビルドが通らない時にも、退避した版が元の場所に戻っている。
FAKE_BUILD_STATUS=1 run build-fails-after-an-interrupted-run backup backup
expect_result 1 OLD-SYSTEM OLD-USER

run resumes-after-an-interrupted-run backup backup
expect_result 0 NEW none

# 公証する道。ビルドした版を公証して staple し、置いたコピーを確かめてから入れ替える。
INSTALL_OPTION= run notarized app none
expect_result 0 NEW none
expect "signing" "$(grep '^signing identity' "$FAKE_LOG")" \
  "signing identity: Developer ID Application: Cyberneura K.K. (2YN5TLNQ9J), APPLE_ID: none"
expect "notarized" "$(grep -c '^xcrun notarytool submit' "$FAKE_LOG" || true)" 1
expect "checked the staged copy" "$(grep -c '^xcrun stapler validate -q .*Kayoiji.app.new$' "$FAKE_LOG" || true)" 1

# 公証の認証情報が無ければ、ビルドの前に止まる。
FAKE_NOTARY_STATUS=1 INSTALL_OPTION= run no-notary-credentials app none
expect_result 1 OLD-SYSTEM none
expect "builds" "$(grep -c '^pnpm' "$FAKE_LOG" || true)" 0

FAKE_NO_IDENTITY=1 INSTALL_OPTION= run no-signing-identity app none
expect_result 1 OLD-SYSTEM none
expect "builds" "$(grep -c '^pnpm' "$FAKE_LOG" || true)" 0

# 置いたコピーの staple を確かめられなければ、今の版を退避せずに止まる。
FAKE_STAGED_VALIDATE_STATUS=1 INSTALL_OPTION= run staged-copy-fails-validation app app
expect_result 1 OLD-SYSTEM OLD-USER
expect "registrations" "$(grep -c '^tool register' "$FAKE_LOG" || true)" 0

# ユーザーごとの場所の版を退避できない。先に退避したインストール先の版が、元に戻っている。
mkdir -p "$work/user-location-is-read-only/home/Library/Input Methods/Kayoiji.app/Contents"
chmod a-w "$work/user-location-is-read-only/home/Library/Input Methods"
run user-location-is-read-only app none
chmod u+w "$user"
expect "exit status" "$status" 1
expect "the system location" "$(version "$system")" OLD-SYSTEM
expect "leftovers in the system location" "$(find "$system" -name 'Kayoiji.app.*' | tr '\n' ' ')" ""

if [[ "$failures" -gt 0 ]]; then
  echo "$failures check(s) failed. Outputs are kept in $work" >&2
  trap - EXIT
  exit 1
fi
echo "ok"
