#!/usr/bin/env bash
# Чистит раздувшийся каталог сборки (по умолчанию ~/projects/.qc-target2):
# incremental целиком, старые (>30 мин) тяжёлые файлы (>25 МБ) из debug/deps.
# Нужно на 4 vCPU / 46 ГБ диска: каждая сборка gui-тестов добавляет ~1–2 ГБ.
#
#   scripts/cleanup-target.sh [минуты] [МБ]
set -euo pipefail

AGE="${1:-30}"
SIZE="${2:-25}"
T="${CARGO_TARGET_DIR:-$HOME/projects/.qc-target2}"

if [[ ! -d "$T" ]]; then
  echo "cleanup-target: нет каталога $T" >&2
  exit 0
fi

rm -rf "$T/debug/incremental" 2>/dev/null || true
if [[ -d "$T/debug/deps" ]]; then
  find "$T/debug/deps" -maxdepth 1 -type f -mmin +"$AGE" -size +"${SIZE}"M -delete 2>/dev/null || true
fi
rm -rf "$T/debug/examples" 2>/dev/null || true

df -h "$T" | tail -1
