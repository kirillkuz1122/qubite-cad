#!/usr/bin/env bash
# Поднять версию пакета одной командой: Cargo.toml, Cargo.lock, CHANGELOG.md.
#
#   scripts/bump-version.sh 0.17.0
#
# Скрипт только правит файлы (без git); затем:
#   git add -A && git commit -m "release: версия 0.17.0 …" && git tag v0.17.0
#   git push origin master --tags
#
# Проверяет, что версии в Cargo.toml и Cargo.lock совпали, а CHANGELOG получил
# заголовок «## [0.17.0] — YYYY-MM-DD» вместо «## [Не выпущено]».
set -euo pipefail

if [[ $# -ne 1 ]]; then
  echo "usage: $0 <X.Y.Z>" >&2
  exit 2
fi
NEW="$1"
if [[ ! "$NEW" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
  echo "bump-version: версия должна быть в формате X.Y.Z, получено: $NEW" >&2
  exit 2
fi
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
TODAY="$(date -u +%F)"

python3 - "$NEW" "$TODAY" <<'PY'
import re
import sys

new, today = sys.argv[1], sys.argv[2]

# --- Cargo.toml: только первая строка version = "..." (в [package]) ---
p = "Cargo.toml"
s = open(p).read()
s2, n = re.subn(r'^version\s*=\s*"[^"]+"', f'version = "{new}"', s, count=1, flags=re.M)
assert n == 1, "Cargo.toml: не найдена строка version"
open(p, "w").write(s2)

# --- Cargo.lock: пакет qubite-cad ---
p = "Cargo.lock"
s = open(p).read()
s2, n = re.subn(
    r'(name = "qubite-cad"\nversion = )"[^"]+"', rf'\g<1>"{new}"', s, count=1
)
assert n == 1, "Cargo.lock: не найден пакет qubite-cad"
open(p, "w").write(s2)

# --- CHANGELOG.md: [Не выпущено] -> [X.Y.Z] — дата ---
p = "CHANGELOG.md"
s = open(p).read()
if "## [Не выпущено]" in s:
    s = s.replace("## [Не выпущено]", f"## [{new}] — {today}", 1)
elif f"## [{new}]" not in s:
    raise SystemExit("CHANGELOG.md: нет ни «## [Не выпущено]», ни заголовка новой версии")
open(p, "w").write(s)
PY

grep -q "^version = \"$NEW\"" Cargo.toml
grep -A2 'name = "qubite-cad"' Cargo.lock | grep -q "version = \"$NEW\""
grep -q "^## \[$NEW\]" CHANGELOG.md

echo "bump-version: $NEW ($TODAY) — Cargo.toml, Cargo.lock, CHANGELOG.md обновлены"
echo "Дальше:"
echo "  git add -A && git commit -m \"release: версия $NEW — …\""
echo "  git tag v$NEW && git push origin master --tags"
