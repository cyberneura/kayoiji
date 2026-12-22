#!/usr/bin/env bash
# Kayoiji をビルドして、入力メソッドとしてインストールする。
# 既にインストールしてあれば、新しい版に置き換えて動かし直す。
#
# ビルドは scripts/build-macos.sh が行い、Developer ID で署名して公証・staple する (公証の認証情報が要る)。
# Cyberneura の証明書を持っていない時は --ad-hoc を付ける。アドホック署名のまま入れる。
#
# OS は、/Library/Input Methods にある入力メソッドだけを、セキュア入力の間も使える入力ソースとして扱う。
# ユーザーごとの ~/Library/Input Methods に入れると、パスワード欄にフォーカスを残したアプリが裏にある間に入力欄から外され、
# 「かな」を押しても打鍵が届かなくなる。管理者の権限が要るが、/Library/Input Methods に入れる。
set -euo pipefail

cd "$(dirname "$0")/.."

build_option=()
case "${1:-}" in
  "") ;;
  --ad-hoc) build_option=(--ad-hoc) ;;
  *)
    echo "Usage: ./scripts/install-macos.sh [--ad-hoc]" >&2
    exit 2
    ;;
esac

# 入れ替えを試す時は、KAYOIJI_INSTALL_ROOT にスクラッチのディレクトリを渡す (scripts/test-install-macos.sh)。
# その下の Library と home/Library を、/Library と ~/Library の代わりに使う。
root="${KAYOIJI_INSTALL_ROOT:-}"
install_dir="$root/Library/Input Methods"
destination="$install_dir/Kayoiji.app"
staging="$install_dir/Kayoiji.app.new"
backup="$install_dir/Kayoiji.app.old"
# ユーザーごとの場所に入っている版。残すと、同じ入力メソッドが 2 か所にある状態になる。
legacy="${root:+$root/home}"
legacy="${legacy:-$HOME}/Library/Input Methods/Kayoiji.app"
legacy_backup="$legacy.old"

# 前の実行が退避の後で止まっていたら、退避した版が唯一の使える版になっている。ビルドが通らない時にも使えるように、
# ビルドより先に元の場所へ戻す。
if [[ ! -e "$destination" && -e "$backup" ]]; then
  echo "前のインストールが途中で止まっていた。退避してあった版を $destination に戻す。"
  if [[ -w "$install_dir" ]]; then
    mv "$backup" "$destination"
  else
    sudo mv "$backup" "$destination"
  fi
fi
if [[ ! -e "$legacy" && -e "$legacy_backup" ]]; then
  echo "前のインストールが途中で止まっていた。退避してあった版を $legacy に戻す。"
  mv "$legacy_backup" "$legacy"
fi

bash scripts/build-macos.sh ${build_option[@]+"${build_option[@]}"}

app="target/release/bundle/macos/Kayoiji.app"

# インストール先に書けない時 (/Library/Input Methods) は、管理者の権限で置く。
if [[ -d "$install_dir" && -w "$install_dir" ]]; then
  as_owner() { "$@"; }
else
  echo "$install_dir に置くために、管理者のパスワードが要る。"
  sudo -v
  as_owner() { sudo "$@"; }
fi
# ここから入れ替えが終わるまで、使う道具は何も出力しない。パスワードを入力した後に止まったように見えないようにする。
echo "インストール中… (辞書を確かめている)"

# 辞書の形式が古いと入力メソッドは起動に失敗し、選んでも何も打てなくなる。
# 動いている版を置き換える前に、同梱した辞書でエンジンが開けることを確かめる。
if ! cargo run --release --quiet -p kayoiji-cli -- --data "$app/Contents/Resources/data" type 'nihongo ' >/dev/null; then
  echo "同梱した辞書を開けない。pnpm data で辞書を作り直してから、もう一度実行する。" >&2
  exit 1
fi

tool_dir="$(mktemp -d)"
trap 'rm -rf "$tool_dir"' EXIT
tool="$tool_dir/input-source"
swiftc -O -o "$tool" scripts/input-source.swift

# インストール先にまだ無くても、同じバンドル ID の入力ソースが有効かを調べられる。
was_enabled="$("$tool" state "$app")"

echo "インストール中… (新しい版に入れ替えている)"
# コピーの途中で失敗しても、動いている版が壊れないようにする。
as_owner mkdir -p "$install_dir"
as_owner rm -rf "$staging" "$backup"
rm -rf "$legacy_backup"
as_owner ditto "$app" "$staging"
if [[ ! -w "$install_dir" ]]; then
  # 管理者だけが書き換えられるようにする。
  as_owner chown -R root:wheel "$staging"
fi
# 公証した版は、置いたコピーの署名と staple を、今の版を退避する前に確かめる。コピーや chown で壊れていたら、今の版を残して止める。
if [[ ${#build_option[@]} -eq 0 ]]; then
  if ! { codesign --verify --deep --strict "$staging" && xcrun stapler validate -q "$staging" \
      && spctl --assess --type execute "$staging"; }; then
    as_owner rm -rf "$staging" || true
    echo "置いた版の署名か公証を確かめられなかった。今の版はそのまま残っている。" >&2
    exit 1
  fi
fi

# 新しい版が使える状態になるまで、今の版を退避して残す。途中で失敗したら今の版に戻す。
had_previous=no
if [[ -e "$destination" ]]; then
  had_previous=yes
fi
# 1 つが戻せなくても、残りを戻す。管理者の権限が要らないユーザーごとの場所を先に戻す。
restore_previous() {
  local restored=yes
  if [[ -e "$legacy_backup" ]]; then
    mv "$legacy_backup" "$legacy" || restored=no
    "$tool" register "$legacy" || true
  fi
  if [[ -e "$backup" ]]; then
    { as_owner rm -rf "$destination" && as_owner mv "$backup" "$destination"; } || restored=no
    "$tool" register "$destination" || true
  elif [[ "$had_previous" == no ]]; then
    as_owner rm -rf "$destination" || restored=no
  fi
  # 今の版があって退避がまだなら、インストール先には今の版がそのまま残っている。
  as_owner rm -rf "$staging" || true
  if [[ "$restored" == yes ]]; then
    echo "インストールに失敗したので、元の状態に戻した。" >&2
  else
    echo "インストールに失敗し、元の状態に戻し切れなかった。退避した版が $backup か $legacy_backup に残っている。" >&2
    echo "もう一度実行すると、退避した版を戻してからやり直す。" >&2
  fi
}
# 関数の中の失敗は、呼び出し側が条件として見る間は set -e で止まらない。1 つずつ結果を返す。
swap() {
  if [[ "$had_previous" == yes ]]; then
    as_owner mv "$destination" "$backup" || return 1
  fi
  # 同じ入力メソッドが 2 か所にある状態で登録しないように、ユーザーごとの場所の版を先に退避する。
  if [[ -e "$legacy" ]]; then
    mv "$legacy" "$legacy_backup" || return 1
  fi
  as_owner mv "$staging" "$destination" || return 1
  "$tool" register "$destination"
}
trap 'restore_previous; exit 130' INT TERM HUP
if ! swap; then
  restore_previous
  exit 1
fi

# 入力ソースとして追加済みだった時に、入れ替えで入力モードがどれも有効でなくなっていたら、先頭の入力モードを有効にする。
enable_status=0
if [[ -n "$was_enabled" ]]; then
  "$tool" enable "$destination" || enable_status=$?
fi
# 2 は、OS が新しい入力モードをまだ認識していないことを表す。今の版に戻すと次も同じ結果になるので、
# 新しい版を残してログインし直してもらう。それ以外の失敗は、今の版に戻す。
if [[ "$enable_status" -ne 0 && "$enable_status" -ne 2 ]]; then
  restore_previous
  exit 1
fi
trap - INT TERM HUP
moved_from_legacy=no
if [[ -e "$legacy_backup" ]]; then
  moved_from_legacy=yes
fi
as_owner rm -rf "$backup"
rm -rf "$legacy_backup"

# 古い版のプロセスが残っていると、置き換えた後も古い版が打鍵を受け続ける。
# 止めておけば、次に入力する時に OS が新しい版を起動する。
pkill -f "$destination/Contents/MacOS/" || true
pkill -f "$legacy/Contents/MacOS/" || true
if [[ -n "$was_enabled" ]]; then
  # 置き場所を移してからログインし直すまで、前から動いているアプリは、入力メソッドが前の場所にあると覚えている。
  # そこにはもう無いので、止めた入力メソッドを起動できず、選んでも何も打てなくなる。起動しておけば、どのアプリもつながる。
  # 止めたプロセスが残っている間に起動すると、OS は起動済みと見て何もしない。
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    pgrep -f "$destination/Contents/MacOS/" > /dev/null || pgrep -f "$legacy/Contents/MacOS/" > /dev/null || break
    sleep 0.5
  done
  open -g "$destination"
fi

if [[ -z "$was_enabled" ]]; then
  echo
  echo "Installed: $destination"
  cat <<'MESSAGE'

「システム設定 → キーボード → 入力ソース → 編集 → +」で「日本語」を選び、Kayoiji を追加する。
一覧に出ない時は、ログインし直す。
MESSAGE
  exit 0
fi

echo
echo "Updated: $destination"
if [[ "$moved_from_legacy" == yes ]]; then
  # 動いているアプリは、起動し直すまで、ユーザーごとの場所にあった時の扱い (セキュア入力の間に入力欄から外す) を続ける。
  echo "ユーザーごとの場所 ($legacy) から移した。ログインし直すと、全部のアプリで有効になる。"
  echo "ログインし直すまでは、Kayoiji が止まると、動いているアプリからは起動できない。その時は open \"$destination\" で起動する。"
fi
if [[ "$enable_status" -eq 2 ]]; then
  echo "入力モードはまだ有効になっていない。ログインし直してから、もう一度インストールする。" >&2
fi
exit "$enable_status"
