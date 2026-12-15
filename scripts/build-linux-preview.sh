#!/usr/bin/env bash
set -euo pipefail
# Packages this checkout only; generates local files and never publishes.
export LC_ALL=C
umask 022
[[ $# == 1 ]] || { echo "usage: $0 OUTPUT_DIR" >&2; exit 2; }
[[ "$(uname -s):$(uname -m)" == "Linux:x86_64" ]] || {
    echo 'Linux x86_64 host required' >&2; exit 2;
}
repo="$(cd -- "$(dirname -- "$0")/.." && pwd -P)"
mkdir -p -- "$1"
out="$(realpath -- "$1")"
cd -- "$repo"
sha="$(git rev-parse --verify HEAD)"
if ! git diff --quiet HEAD --; then
    echo 'Commit tracked changes before packaging; archive label must match the source.' >&2
    exit 2
fi
target="$(realpath -m -- "${CARGO_TARGET_DIR:-$repo/target}")"
export SOURCE_DATE_EPOCH="$(git show -s --format=%ct "$sha")"
# Keep paths portable and do not strip/alter files kept in the Cargo target.
# Encoded rustflags preserve a checkout path containing spaces.
if [[ ! -v CARGO_ENCODED_RUSTFLAGS ]]; then
    read -r -a inherited <<< "${RUSTFLAGS:-}"
    export CARGO_ENCODED_RUSTFLAGS="$(IFS=$'\x1f'; printf '%s' "${inherited[*]}")"
fi
CARGO_ENCODED_RUSTFLAGS+="${CARGO_ENCODED_RUSTFLAGS:+$'\x1f'}--remap-path-prefix=$repo=/src/qubite-cad"
export CARGO_ENCODED_RUSTFLAGS
export CC_SHELL_ESCAPED_FLAGS=1
quoted_map="$(python3 -c 'import shlex,sys; print(shlex.quote(sys.argv[1]))' "-ffile-prefix-map=$repo=/src/qubite-cad")"
export CXXFLAGS="${CXXFLAGS:+$CXXFLAGS }$quoted_map"
CARGO_TARGET_DIR="$target" cargo build --locked --release --features gui,mcp \
    --bin qc-gui --bin qubite-cad --bin qc-mcp --example web_command >&2
name="qubite-cad-preview-${sha:0:12}-linux-x86_64"
tmp="$(mktemp -d "$out/.package.XXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT
pkg="$tmp/$name"
mkdir -p -- "$pkg/libexec" "$pkg/THIRD-PARTY"
git -C "$repo" archive "$sha" README.md LICENSE Cargo.lock docs assets web \
    examples/parts examples/templates examples/documents | tar -xf - -C "$pkg"
for exe in qc-gui qubite-cad qc-mcp; do install -m 0755 "$target/release/$exe" "$pkg/$exe"; done
install -m 0755 "$target/release/examples/web_command" "$pkg/libexec/web_command"
for exe in qc-gui qubite-cad qc-mcp libexec/web_command; do
    strip --strip-unneeded "$pkg/$exe"
    ldd "$pkg/$exe" > "$tmp/dependencies.txt"
    if grep -Fq 'not found' "$tmp/dependencies.txt"; then
        echo "unresolved dependencies for $exe" >&2; exit 1
    fi
    if [[ "$repo" != /src/qubite-cad ]] && grep -aFq "$repo" "$pkg/$exe"; then
        echo "private build checkout path embedded in $exe" >&2; exit 1
    fi
done
install -m 0644 "$pkg"/docs/licenses/OCCT-*.txt "$pkg/THIRD-PARTY/"
cadrum_license=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -path '*/cadrum-0.9.3/LICENSE' -print -quit)
if [[ -z "$cadrum_license" ]]; then
    echo 'Cannot locate locked Cadrum license; use the standard Cargo registry or set CARGO_HOME' >&2
    exit 1
fi
install -m 0644 "$cadrum_license" "$pkg/THIRD-PARTY/cadrum-MIT.txt"
host="$(rustc -vV | sed -n 's/^host: //p')"
cargo metadata --locked --format-version 1 --filter-platform "$host" \
    --features gui,mcp > "$tmp/dependency-metadata.json"
python3 - "$tmp/dependency-metadata.json" "$pkg/THIRD-PARTY" <<'NOTICES'
import json
from pathlib import Path
import shutil
import sys

metadata = json.loads(Path(sys.argv[1]).read_text())
destination = Path(sys.argv[2])
resolve = metadata["resolve"]
nodes = {node["id"]: node for node in resolve["nodes"]}
packages = {package["id"]: package for package in metadata["packages"]}
pending = [resolve["root"]]
selected = set()
while pending:
    package_id = pending.pop()
    if package_id in selected:
        continue
    selected.add(package_id)
    for dependency in nodes[package_id]["deps"]:
        if any(kind["kind"] != "dev" for kind in dependency["dep_kinds"]):
            pending.append(dependency["pkg"])

index = []
for package in sorted((packages[i] for i in selected), key=lambda p: (p["name"], p["version"])):
    if not package["source"]:
        continue
    name = f'{package["name"]}-{package["version"]}'
    root = Path(package["manifest_path"]).parent
    notices = {p for p in root.iterdir() if p.name.upper().startswith(
        ("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT", "PATENTS", "UNLICENSE")
    )}
    if package["license_file"]:
        notices.add(root / package["license_file"])
    copied = []
    for path in sorted(notices):
        if not path.is_file() or not path.resolve().is_relative_to(root.resolve()):
            continue
        target = destination / "rust" / name / path.name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, target)
        copied.append(path.name)
    index.append(f'{name}\t{package["license"] or "(see package)"}\t{", ".join(copied)}')
(destination / "RUST-NOTICES.tsv").write_text(
    "crate\tlicense\tnotice files in rust/<crate-version>\n" + "\n".join(index) + "\n", encoding="utf-8"
)
NOTICES
cat > "$pkg/THIRD-PARTY/SOURCES.txt" <<SOURCES
Qubite CAD: https://github.com/kirillkuz1122/qubite-cad/tree/$sha
Cadrum: https://crates.io/crates/cadrum/0.9.3
Open CASCADE Technology: https://github.com/Open-Cascade-SAS/OCCT/tree/V8_0_2
Open CASCADE prebuilt SDK: https://github.com/lzpel/cadrum/releases/tag/occt-8_0_2_rev0
SOURCES

cat > "$pkg/qc-web" <<'WEB'
#!/usr/bin/env bash
set -euo pipefail
root="$(cd -- "$(dirname -- "$0")" && pwd)"
if ! command -v python3 >/dev/null 2>&1; then
    echo "Для веб-версии нужен Python 3; нативное окно: ./qc-gui" >&2
    exit 127
fi
exec python3 -I "$root/web/local/serve.py" "$@" --worker "$root/libexec/web_command"
WEB
chmod 0755 "$pkg/qc-web"
requirements() {
    local prefix="$1"
    (for exe in qc-gui qubite-cad qc-mcp libexec/web_command; do readelf --version-info "$pkg/$exe"; done) |
        grep -oE "${prefix}_[0-9]+(\\.[0-9]+)+" | sort -V | tail -n 1
}
glibc="$(requirements GLIBC)"
glibcxx="$(requirements GLIBCXX)"
cxxabi="$(requirements CXXABI)"
cat > "$pkg/BUILD-INFO.txt" <<BUILD
kind=linux-x86_64-preview (not a tagged release)
commit=$sha
source=https://github.com/kirillkuz1122/qubite-cad/tree/$sha
rustc=$(rustc --version)
build_os=$(uname -sm)
source_commit_date=$(git -C "$repo" show -s --format=%cI "$sha")
required_max_glibc_symbol=$glibc
required_max_glibcxx_symbol=$glibcxx
required_max_cxxabi_symbol=$cxxabi
BUILD
(cd -- "$pkg" && sha256sum qc-gui qubite-cad qc-mcp libexec/web_command > BIN-SHA256SUMS)
cat > "$pkg/README-PREVIEW.md" <<README
# Qubite CAD: предпросмотр Linux x86_64, ${sha:0:12}

Локальная сборка указанного коммита, не старый релиз v0.19.0 и не новый тег. Команды --version показывают номер из Cargo; точный идентификатор в BUILD-INFO.txt.

## Запуск без Cargo

Распакуйте архив, откройте терминал в распакованной папке:

- ./qc-gui — пустое окно. Открыть пример: ./qc-gui examples/parts/flange_rounded.json
- ./qubite-cad --help — CLI. Проверить пример: ./qubite-cad info examples/parts/flange_rounded.json
- ./qc-mcp --root /путь/к/отдельной/папке — MCP по stdin/stdout для настроенного клиента. Не указывайте широкий домашний каталог без необходимости. Подробнее docs/MCP.md.
- ./qc-web --open — веб-редактор; можно открыть напечатанный адрес вручную. Нужен Python 3 и браузер с WebGL. Ctrl+C останавливает сервис. Адрес только 127.0.0.1: не проксируйте порт наружу. Cargo, Node и системный OpenCASCADE не нужны.

## Первая деталь

В нативном окне выберите «Эскиз», нарисуйте замкнутый контур, перейдите к предпросмотру, задайте высоту и примените. Сохраните редактируемый JSON. Для печати экспортируйте 3MF и проверьте его в своём слайсере. См. docs/NATIVE-WORKBENCH.md и docs/USAGE.md.

Веб-версия проще нативной. Сохраняйте JSON, чтобы продолжить редактирование; STL не переносит историю. Сервис не хранит пользовательские проекты. Модуль Qubite не установлен.

## Требования

Linux x86_64. Нативному окну нужна графическая сессия X11 или Wayland и рабочий WGPU-драйвер (Vulkan/OpenGL). Бинарники требуют системных символов до $glibc, $glibcxx и $cxxabi. При ошибке о версии библиотеки используйте совместимую систему, не заменяйте системную libc вручную.
README
archive="$out/$name.tar.gz"
tar --sort=name --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 --numeric-owner \
    -C "$tmp" -cf - "$name" | gzip -n > "$tmp/$name.tar.gz"
mv -- "$tmp/$name.tar.gz" "$archive"
(cd -- "$out" && sha256sum "$(basename -- "$archive")" > "$(basename -- "$archive").sha256")
printf '%s\n' "$archive"
