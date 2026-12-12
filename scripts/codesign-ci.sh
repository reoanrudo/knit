#!/bin/bash
# GitHub Actions 上で Mac 版にコード署名するための準備と後片付け。
#
#   bash scripts/codesign-ci.sh setup      証明書を一時キーチェーンへ読み込む
#   bash scripts/codesign-ci.sh teardown   一時キーチェーンを検索順から外して消す
#
# Secrets:
#   KNIT_CODESIGN_P12_BASE64  自己署名の証明書と秘密鍵の p12 を base64 した物
#   KNIT_CODESIGN_PASSWORD    p12 のパスワード
# 証明書の公開部分だけを scripts/codesign/Knit-Code-Signing.cer に置いてある
# (信頼設定に使う。秘密鍵はリポジトリに入れない)。
#
# なぜ自己署名か: macOS のアクセシビリティ許可は「署名した証明書」に紐づいて保存
# される。アドホック署名はビルドごとに別物扱いになるため、更新のたびに許可が
# 外れていた。同じ証明書で署名し続ければ許可は維持される。Apple の証明書
# (Developer ID / Apple Development)があれば package-mac.sh がそれを優先する。
set -euo pipefail
cd "$(dirname "$0")/.."

CERT=scripts/codesign/Knit-Code-Signing.cer
NAME="Knit Code Signing"
WORK="${RUNNER_TEMP:-/tmp}"
KC="$WORK/knit-codesign.keychain-db"
PATHFILE="$WORK/knit-codesign.keychain-path"

case "${1:-}" in
  setup)
    if [ -z "${KNIT_CODESIGN_P12_BASE64:-}" ] || [ -z "${KNIT_CODESIGN_PASSWORD:-}" ]; then
      # fork からのプルリクエスト等で Secrets が無いとき。呼び出し元が扱いを決める
      echo '[codesign-ci] Secrets に KNIT_CODESIGN_P12_BASE64 / KNIT_CODESIGN_PASSWORD がありません' >&2
      exit 3
    fi
    rm -f "$KC" "$PATHFILE"
    KCPASS=$(openssl rand -hex 24)
    security create-keychain -p "$KCPASS" "$KC"
    security set-keychain-settings -lut 21600 "$KC"
    security unlock-keychain -p "$KCPASS" "$KC"
    P12="$WORK/knit-codesign.p12"
    printf '%s' "$KNIT_CODESIGN_P12_BASE64" | base64 --decode > "$P12"
    security import "$P12" -k "$KC" -P "$KNIT_CODESIGN_PASSWORD" -T /usr/bin/codesign -T /usr/bin/security
    rm -f "$P12"
    # 秘密鍵の利用を codesign に許可する。これが無いと、署名のたびに
    # 「codesign が鍵を使おうとしています」の確認待ちになり、画面の無い CI では
    # そのまま止まる(実際に一度止まった)
    security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$KCPASS" "$KC" >/dev/null
    # 自己署名の証明書は既定で信頼されていない。信頼が無いと find-identity -v が
    # 有効な署名者として数えず、codesign --verify も警告を出す。画面の無い
    # ランナーでは「ユーザー領域への信頼追加」が承認待ちで止まるので、
    # パスワード無しの sudo が使えるときだけシステム領域へ入れる
    # (GitHub の macOS ランナーは sudo がパスワード無しで通る)
    if sudo -n true 2>/dev/null; then
      sudo -n security add-trusted-cert -d -r trustRoot -k /Library/Keychains/System.keychain "$CERT" \
        || echo '[codesign-ci] 信頼の登録に失敗しました(署名は続けます)' >&2
    else
      echo '[codesign-ci] sudo が使えないため証明書の信頼登録はしません(署名は続けます)' >&2
    fi
    # package-mac.sh が見つけられるよう、検索順の先頭に置く
    security list-keychains -d user -s "$KC" $(security list-keychains -d user | tr -d '"')
    # 有効(-v)として数えられない環境もあるため、このキーチェーン内の署名者を直接数える
    if ! security find-identity -p codesigning "$KC" | grep -q "\"$NAME\""; then
      echo "[codesign-ci] $NAME を読み込めませんでした" >&2
      security find-identity -p codesigning "$KC" >&2 || true
      exit 1
    fi
    echo "$KC" > "$PATHFILE"
    echo "[codesign-ci] $NAME を一時キーチェーンへ読み込みました"
    ;;
  teardown)
    [ -f "$PATHFILE" ] || exit 0
    KC=$(cat "$PATHFILE")
    # 検索順から外してから消す(空の検索順を渡さない)
    REST=$(security list-keychains -d user | tr -d '"' | grep -v -x -F "$KC" || true)
    # shellcheck disable=SC2086
    [ -n "$REST" ] && security list-keychains -d user -s $REST
    # システム領域へ入れた信頼設定を外す(残すと次の実行で二重になる)
    if sudo -n true 2>/dev/null; then
      sudo -n security remove-trusted-cert -d "$CERT" 2>/dev/null || true
    fi
    security delete-keychain "$KC" 2>/dev/null || true
    rm -f "$PATHFILE"
    echo "[codesign-ci] 一時キーチェーンを片付けました"
    ;;
  *)
    echo 'usage: codesign-ci.sh setup|teardown' >&2
    exit 2
    ;;
esac
