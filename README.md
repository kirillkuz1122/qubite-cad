# Qubite CAD

Параметрический CAD для Linux на Rust. Ядро — [cadrum](https://github.com/lzpel/cadrum) со статически слинкованным headless [OpenCASCADE](https://dev.opencascade.org/) 8.0.2.

Цель проекта — быстрый и лёгкий инструмент твердотельного моделирования: примитивы, булевы операции, параметрическая история фич, экспорт STEP/STL/3MF. Без облака, без телеметрии, без Electron.

## Возможности

- **Примитивы и булевы операции:** `box`, `cylinder`, `sphere`, `cone`; `add` / `cut` / `intersect`.
- **2D → 3D:** `extrude` (`circle`, `polygon`, `plate` с круглыми отверстиями), `sketch_extrude` (2D-скетчер с ограничениями и LM-решателем), `revolve`.
- **Продвинутая геометрия:** `loft`, `sweep`, `coil`, `thread` (метрическая резьба M3…M20), `hole` (сквозное/глухое), `shell`, `fillet_all`/`chamfer_all` и `fillet_edges`/`chamfer_edges`, `linear_pattern`, [`circular_pattern`](docs/CIRCULAR-PATTERN.md), `mirror`, `scale`, `split`, `offset`, `text` (шрифт 5×7), `rib`, импорт `step`.
- **Параметры и выражения:** таблица `parameters` (числа или строки-выражения `width / 2`, `sqrt`, `sin`, `min`, `max`, …) в числовых полях фич; `qc params list|set|eval`; пересчёт без потери выражений.
- **Параметрический `part.json` (schema v2):** история фич с `id`, `name`, `enabled`, `rollback` (откат до шага); старые v1-файлы читаются и мигрируют в v2.
- **Материал как поле модели:** блок `material` (`id`, переопределения плотности/цены) — типизированное поле `Part`, переживает все сохранения; `qc set-material <part.json> <ID|none> [--density] [--price] [--clear]`, `--material` в `qc measure`/`report`/`print`/`export`, наследование в `qc csv` и масса/цена по материалу каждой детали в `qc batch`.
- **Таймлайн:** `qc timeline`, `qc feature add|edit|remove|move|enable|disable|rename|duplicate`, `qc rollback N`; в GUI — список истории с подавлением, переименованием, удалением и маркером отката.
- **Шаблоны и плита:** каталог шаблонов печати (`qc template list|info|expand|check`: `enclosure`, `gridfinity-box`) и сборка нескольких разных деталей в один 3MF на столе (`qc plate`).
- **Инспекция и отчёты:** `qc measure`, `qc materials`, `qc report` (Markdown/JSON), `qc diff` (объём, масса, габариты, фичи, параметры), `qc drawing` (2D-чертёж в SVG: три ортографических вида и изометрия на листе A4 с рамкой и штампом, скрытые линии `--hidden`, масштаб `--scale`, `--json`).
- **Пакетная обработка:** `qc batch` (таблица/JSON/CSV/Markdown-отчёт по каталогу деталей) и `qc csv` (N вариантов из `part.json` и CSV-таблицы параметров).
- **Печать:** 3MF (`-f 3mf`, `--parts`, `--place-on-bed`), точная тесселяция с нормализацией сетки (сварка вершин, удаление вырожденных и дубликатов, согласованный обход — замкнутый манифолд в STL/3MF, объём сходится с B-rep < 0.5 %), `qc check-print` (манифолд, объём, габариты, стол; `--dfm` — нависания, рекомендация ориентации, оценка тонких стенок), `qc profile list/set` — мастер профилей OrcaSlicer (поиск профилей, выбор принтера/процесса/филамента и стола → `slicer.json`, выбор в GUI), preflight перед `qc slice` (сетка/стол/профили), `qc slice` через OrcaSlicer CLI, `qc print` — печатный пакет одной командой (3MF + G-code + `report.json` с SHA-256, временем, пластиком и ценой), `qc gcode-info` (слои, время, пластик, цена).
- **GUI:** окно на eframe/egui — правка параметров фич, скетчер, мастер отверстий, палитра команд, undo/redo, автосохранение и восстановление после краша, разрез вьюпорта по `z = const`, плита (несколько деталей на столе: автораскладка, показ и экспорт 3MF), 3D-вьюпорт и экспорт STEP/STL.
- **MCP-сервер `qc-mcp`:** 23 инструмента для ИИ-агента (включая `apply_edits` с `expected_revision`/`idempotency_key`, `set_parameters`, `validate`, `measure`, `export_*`, `render_snapshot`). См. [docs/MCP.md](docs/MCP.md).
- **Диагностика и установка:** `qc doctor` (версия, права, конфиг, OrcaSlicer, glibc, диск, примеры и шаблоны), `qc repair` (диагностика и безопасная починка `part.json`: дубли `id`, `rollback`/`next_feature_id`, миграция v1→v2, битые выражения и осиротевшие `step.path`, с бэкапом `<file>.bak`), сборка `.deb` (`scripts/build-deb.sh`).
- **Экспорт:** STEP, STL и 3MF.

Полное руководство по формату `part.json`, командам и кодам возврата — [docs/USAGE.md](docs/USAGE.md).

## Статус

Работающий вертикальный срез: параметрическая деталь из `part.json` (или `qc template expand`) → STEP/STL/3MF → нарезка через OrcaSlicer. История версий — в [CHANGELOG.md](CHANGELOG.md).

```
Qubite CAD: куб 20×20×20 мм, сквозное отверстие r=5 мм
Объём детали: 6429.204 мм³
STEP: examples_output/demo.stp — 19122 байт
STL:  examples_output/demo.stl — 7284 байт
```

## Сборка

```bash
cargo build --release
cargo test
```

Требования: Rust 1.99+, Linux, C++-компилятор для FFI-слоя. OpenCASCADE линкуется статически и собирается вместе с крейтом — системный OCCT ставить не нужно.

### Вьюпорт (offscreen-рендер, feature `viewport`)

Модуль `viewport` отключаемый: без фичи крейт не тянет wgpu и собирается как чистое ядро.

```bash
cargo test --features viewport --test viewport   # камера, сетка куба, RGBA-кадр, PNG
```

Нужен любой wgpu-адаптер (GPU или software: Vulkan/lavapipe, GL/llvmpipe). Если адаптера нет, тесты печатают `skip: no adapter` и проходят.

### Окно (feature `gui`, eframe 0.38)

```bash
cargo run --release --features gui --bin qc-gui                 # пустое окно
cargo run --release --features gui --bin qc-gui -- examples/parts/flange.json
cargo test --features gui --test gui                            # логика без запуска окна
```

Окно: слева путь к `part.json`, список фич с **редактируемыми параметрами** (изменения сохраняются обратно в `part.json`), экспорт STEP/STL, габарит/объём/грани; справа 3D-вьюпорт (ЛКМ — орбита, колесо — зум, `F` — вписать деталь). Есть скетчер, мастер отверстий, палитра команд, undo/redo, автосохранение (`<stem>.autosave.json`) и разрез по плоскости `z = const`.

Запуск окна требует X11/Wayland и GPU; на headless-сервере проверяются только сборка и тесты (`gui` не входит в `default`).

### MCP-сервер (feature `mcp`)

```bash
cargo build --release --features mcp --bin qc-mcp
./target/release/qc-mcp --root ~/qubite-workspace
```

Подробнее — [docs/MCP.md](docs/MCP.md).

### Релиз

```bash
scripts/bump-version.sh 0.17.0   # Cargo.toml, Cargo.lock и CHANGELOG.md одной командой
git add -A && git commit -m "release: версия 0.17.0 — …" && git tag v0.17.0
git push origin master --tags    # CI + Release: tar.gz, .deb, SHA256SUMS (Ubuntu 22.04, glibc 2.35)
```

## Архитектура

| Модуль | Назначение |
|---|---|
| `kernel` | Примитивы (box, cylinder, sphere, cone), выдавливание 2D-профилей, трансформации |
| `boolean`, `fillet`, `shell` | Объединение/вычитание/пересечение, скругления и фаски, оболочка |
| `io`, `threemf`, `check` | Экспорт STEP/STL/3MF, тесселяция, проверка сетки перед печатью |
| `part` | Параметрическая модель детали (JSON, параметры/выражения) → тело |
| `expr`, `history` | Движок выражений и операции над историей фич |
| `sketch`, `template` | 2D-скетчер с ограничениями и шаблоны печати |
| `drawing` | 2D-чертёж в SVG: ортографические виды, скрытые линии, A4 и штамп |
| `slicer`, `gcode` | Поиск OrcaSlicer, нарезка и разбор G-code |
| `viewport` | Offscreen-рендер без окна: камера, сетка из `Solid`, PNG (feature `viewport`) |
| `gui` | Окно eframe/egui: панель детали, 3D-вьюпорт, экспорт (feature `gui`) |
| `error` | Единый тип ошибок |
| `cli` | Командный интерфейс `qc` (clap): 27 подкоманд (см. `qc --help`) |

## Использование

```bash
# Демо (то же, что без команды): куб 20×20×20 со сквозным отверстием r=5 → examples_output/demo.stp и demo.stl
cargo run --release -- demo

# Деталь из JSON → STEP (и при желании STL)
qc build examples/parts/cube.json -o cube.stp
qc build examples/parts/flange.json -o out/flange.stp --stl out/flange.stl

# Экспорт с явным форматом (step|stl|3mf)
qc export examples/parts/flange.json --format stl -o out/flange.stl

# Справка о детали и проверка без записи файлов
qc info examples/parts/flange.json --json
qc validate --strict --geometry --json examples/parts/cube.json

# Параметры, материал, отчёт, шаблон
qc params set part.json width=100
qc set-material part.json petg --density 1.27
qc measure examples/parts/cube.json --json
qc drawing examples/parts/flange.json --hidden -o out/flange.svg
qc template list
qc template expand enclosure --param length=120 -o out/enclosure
```

Глобальные флаги: `--quiet` (без обычных сообщений), `--json` (машинный вывод в JSON), `--verbose` (тайминги в stderr).

Коды возврата: `0` — успех, `2` — ошибка модели/JSON или аргументов CLI, `3` — ошибка ядра (булевы операции, STEP), `4` — ошибка ввода-вывода, `5` — провалена проверка (`check-print`/`batch`/`csv`/`doctor`/`plate`) или остались проблемы `repair`, `6` — ошибка слайсера, `1` — прочее, `130` — Ctrl+C.

## Лицензия

MIT
