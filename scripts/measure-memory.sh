#!/usr/bin/env bash
# リリースビルドのブラウザで URL を開き、最大常駐メモリ (max RSS) を測る (Linux 用)。
#
# GNU time が報告する最大常駐メモリは、共有ライブラリ (libc や OpenSSL など) の分も含む。
# Windows 版 (measure-memory.ps1) の「ピーク時のプライベートメモリ」とは比べられないので、
# Linux の中での変更前後の比較に使う参考値とする。
# 通常は `mise run mem -- <URL>` から呼び出す (先にリリースビルドが走る)。
# ウィンドウは、最初に描いてから 1 秒後に自動で閉じる (環境変数 MY_BROWSER_CLOSE_AFTER_MS)。
# 先頭に --text を付けると、第1章と同じく端末に表示したときを測る。
#
# 例: mise run mem -- https://example.org/
#     RUNS=5 bash scripts/measure-memory.sh --text https://example.org/ https://example.org/
set -euo pipefail

if [ "$#" -eq 0 ]; then
  echo "使い方: $0 [--text] <URL>..." >&2
  exit 2
fi
export MY_BROWSER_CLOSE_AFTER_MS=1000
# macOS などの BSD 版の time は `-f` を持たないので、`--version` が通るか (GNU 版か) で確かめる
if ! /usr/bin/time --version > /dev/null 2>&1; then
  echo "GNU time (/usr/bin/time) が必要です (Debian や Ubuntu なら sudo apt install time)" >&2
  exit 1
fi

runs="${RUNS:-3}"
root="$(cd "$(dirname "$0")/.." && pwd)"
exe="${CARGO_TARGET_DIR:-$root/target}/release/my-browser"
report="$(mktemp)"
errors="$(mktemp)"
trap 'rm -f "$report" "$errors"' EXIT

echo "最大常駐メモリ (KB)"
min=""
for _ in $(seq "$runs"); do
  if ! /usr/bin/time -f '%M' -o "$report" "$exe" "$@" > /dev/null 2> "$errors"; then
    echo "ブラウザが失敗しました:" >&2
    cat "$errors" >&2
    exit 1
  fi
  # 失敗したときは前の行に終了コードが書かれるので、最後の行を読む
  kb="$(tail -n 1 "$report")"
  echo "$kb"
  if [ -z "$min" ] || [ "$kb" -lt "$min" ]; then
    min="$kb"
  fi
done
echo "$*: 最大常駐メモリ $min KB (最小値 / $runs 回)"
