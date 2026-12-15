#!/usr/bin/env bash
# Сборка .deb без внешних зависимостей: только bash, coreutils, tar и ar.
#
# Использует уже собранные release-бинари (по умолчанию
# ${CARGO_TARGET_DIR:-<repo>/target}/release):
#   qubite-cad, qc-gui, qc-mcp
# Раскладка:
#   usr/bin/qubite-cad, usr/bin/qc -> qubite-cad, usr/bin/qc-gui, usr/bin/qc-mcp
#   usr/share/qubite-cad/examples/parts/*.json
#   usr/share/qubite-cad/examples/templates/*/template.json
#   usr/share/doc/qubite-cad/{README.md,USAGE.md,LICENSE,copyright}
#   DEBIAN/{control,md5sums} + debian-binary в ar-архиве
# Результат: ${OUT_DIR:-<repo>/target}/qubite-cad_<версия>_<арх>.deb
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$ROOT/Cargo.toml" | head -n 1)"
if [[ -z "$VERSION" ]]; then
  echo "build-deb: не удалось прочитать version из Cargo.toml" >&2
  exit 1
fi

ARCH="${ARCH:-amd64}"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
BIN_DIR="${BIN_DIR:-$TARGET_DIR/release}"
OUT_DIR="${OUT_DIR:-$ROOT/target}"
MAINTAINER="${MAINTAINER:-Kirill Kuznetsov <k82018571@gmail.com>}"

OUT="$OUT_DIR/qubite-cad_${VERSION}_${ARCH}.deb"

for bin in qubite-cad qc-gui qc-mcp; do
  if [[ ! -x "$BIN_DIR/$bin" ]]; then
    echo "build-deb: не найден исполняемый $BIN_DIR/$bin" >&2
    echo "  сначала соберите release: cargo build --release --features gui,mcp" >&2
    exit 1
  fi
done

if [[ ! -d "$ROOT/examples/parts" ]]; then
  echo "build-deb: нет каталога $ROOT/examples/parts" >&2
  exit 1
fi
if [[ ! -d "$ROOT/examples/templates" ]]; then
  echo "build-deb: нет каталога $ROOT/examples/templates" >&2
  exit 1
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/qubite-deb.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

STAGE="$WORK/pkg"
mkdir -p \
  "$STAGE/DEBIAN" \
  "$STAGE/usr/bin" \
  "$STAGE/usr/share/qubite-cad/examples/parts" \
  "$STAGE/usr/share/qubite-cad/examples/templates" \
  "$STAGE/usr/share/doc/qubite-cad"

install -m 0755 "$BIN_DIR/qubite-cad" "$STAGE/usr/bin/qubite-cad"
install -m 0755 "$BIN_DIR/qc-gui" "$STAGE/usr/bin/qc-gui"
install -m 0755 "$BIN_DIR/qc-mcp" "$STAGE/usr/bin/qc-mcp"
ln -s qubite-cad "$STAGE/usr/bin/qc"

cp "$ROOT"/examples/parts/*.json "$STAGE/usr/share/qubite-cad/examples/parts/"
chmod 0644 "$STAGE"/usr/share/qubite-cad/examples/parts/*.json

cp -R "$ROOT/examples/templates/." "$STAGE/usr/share/qubite-cad/examples/templates/"
find "$STAGE/usr/share/qubite-cad/examples/templates" -type f -exec chmod 0644 {} +

install -m 0644 "$ROOT/README.md" "$STAGE/usr/share/doc/qubite-cad/README.md"
install -m 0644 "$ROOT/docs/USAGE.md" "$STAGE/usr/share/doc/qubite-cad/USAGE.md"
if [[ -f "$ROOT/LICENSE" ]]; then
  install -m 0644 "$ROOT/LICENSE" "$STAGE/usr/share/doc/qubite-cad/LICENSE"
  install -m 0644 "$ROOT/LICENSE" "$STAGE/usr/share/doc/qubite-cad/copyright"
fi
chmod 0755 "$STAGE"
find "$STAGE/usr" -type d -exec chmod 0755 {} +

INSTALLED_KB="$(du -sk "$STAGE" | cut -f1)"

cat > "$STAGE/DEBIAN/control" <<EOF
Package: qubite-cad
Version: $VERSION
Section: utils
Priority: optional
Architecture: $ARCH
Maintainer: $MAINTAINER
Installed-Size: $INSTALLED_KB
Depends: libc6 (>= 2.35), libgcc-s1, libstdc++6
Recommends: mesa-vulkan-drivers
Description: Qubite CAD — параметрические детали из JSON в STEP/STL/3MF
 Qubite CAD — локальный параметрический CAD для Linux: примитивы,
 булевы операции, история фич, экспорт STEP/STL/3MF, нарезка через OrcaSlicer.
 В пакет входят CLI qubite-cad (он же qc), GUI qc-gui, MCP-сервер qc-mcp
 и примеры деталей и шаблонов печати в /usr/share/qubite-cad/examples/.
EOF
chmod 0644 "$STAGE/DEBIAN/control"

# md5sums по файлам данных (без симлинков), пути относительно корня пакета.
(
  cd "$STAGE"
  find usr -type f -exec md5sum {} + | sort -k2 > DEBIAN/md5sums
)
chmod 0644 "$STAGE/DEBIAN/md5sums"

printf '2.0\n' > "$WORK/debian-binary"
chmod 0644 "$WORK/debian-binary"

tar -C "$STAGE/DEBIAN" --owner=0 --group=0 --numeric-owner \
  -czf "$WORK/control.tar.gz" .
tar -C "$STAGE" --owner=0 --group=0 --numeric-owner --exclude='./DEBIAN' \
  -czf "$WORK/data.tar.gz" .

mkdir -p "$OUT_DIR"
rm -f "$OUT"
(
  cd "$WORK"
  ar r "$OUT" debian-binary control.tar.gz data.tar.gz >/dev/null
)

members="$(ar t "$OUT")"
if [[ "$(printf '%s\n' "$members" | head -n 1)" != "debian-binary" ]]; then
  echo "build-deb: в архиве $OUT первым должен идти debian-binary" >&2
  printf '%s\n' "$members" >&2
  exit 1
fi

printf '%s\n' "$members"
echo "Готово: $OUT ($(du -h "$OUT" | cut -f1))"
