# Qubite CAD

Параметрический CAD для Linux на Rust. Ядро — [cadrum](https://github.com/lzpel/cadrum) со статически слинкованным headless [OpenCASCADE](https://dev.opencascade.org/) 8.0.2.

Цель проекта — быстрый и лёгкий инструмент твердотельного моделирования: примитивы, булевы операции, параметрическая история фич, экспорт STEP/STL. Без облака, без телеметрии, без Electron.

## Возможности

- **Примитивы и булевы операции:** `box`, `cylinder`, `sphere`, `cone`; `add` / `cut` / `intersect`.
- **Выдавливание из 2D (`extrude`):** профили `circle`, `polygon` и `plate` (пластина с круглыми отверстиями) вдоль `+Z`.
- **Эскиз → 3D (`sketch_extrude`):** 2D-скетчер с ограничениями (coincident, horizontal, vertical, distance, fixed_point) и LM-решателем → замкнутый контур → тело.
- **Тело вращения (`revolve`):** сечение `(r, z)` вокруг оси Z на угол 0…360°.
- **Скругления и фаски:** `fillet_all` и `chamfer_all` — все рёбра; `fillet_edges`/`chamfer_edges` — выбранные рёбра (`indices`/`at`/`dir`).
- **Отверстия, оболочка, массивы:** `hole` (сквозное/глухое), `shell` (тонкостенная оболочка), `linear_pattern`, `mirror`.
- **Параметрический `part.json` (schema v2):** история фич с `id`, `name`, `enabled`; `rollback` (откат до шага); старые v1-файлы читаются.
- **Таймлайн:** `qc timeline`, `qc feature add|edit|remove|move|enable|disable|rename|duplicate`, `qc rollback N`; в GUI — список истории с подавлением, переименованием, удалением и маркером отката.
- **MCP-сервер `qc-mcp`:** 20 инструментов для ИИ-агента (строит и правит модель: `add_feature`, `update_feature`, `delete_feature`, `reorder_feature`, `freeze_feature`, `evaluate`, `export_*`, `render_snapshot`…). См. [docs/MCP.md](docs/MCP.md).
- **Печать:** 3MF (`-f 3mf`, `--parts`, `--place-on-bed`), `qc check-print` (манифолд, объём, габариты, стол), `qc slice` через OrcaSlicer CLI, `qc gcode-info` (слои, время, пластик, цена).
- **Редактируемый GUI:** окно на eframe/egui — правка параметров фич и сохранение обратно в `part.json`, 3D-вьюпорт и экспорт STEP/STL.
- **Экспорт:** STEP и STL с обратной проверкой объёма.

## Статус

Ранняя стадия. Работающий вертикальный срез: куб с настоящим сквозным цилиндрическим отверстием → STEP + STL.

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

Окно: слева путь к part.json, список фич с **редактируемыми параметрами** (изменения сохраняются обратно в `part.json`), экспорт STEP/STL, габарит/объём/грани; справа 3D-вьюпорт (ЛКМ — орбита, колесо — зум, `F` — вписать деталь). Картинка считается тем же `OffscreenRenderer`, что и в `viewport`, и заливается в одну RGBA-текстуру egui.

Запуск окна требует X11/Wayland и GPU; на headless-сервере проверяются только сборка и тесты (`gui` не входит в `default`).

## Архитектура

| Модуль | Назначение |
|---|---|
| `kernel` | Примитивы (box, cylinder, sphere, cone), выдавливание 2D-профилей, трансформации |
| `boolean` | Объединение, вычитание, пересечение тел (OpenCASCADE) |
| `io` | Экспорт STEP и STL |
| `part` | Параметрическая модель детали (JSON) → тело |
| `viewport` | Offscreen-рендер без окна: камера, сетка из `Solid`, PNG (feature `viewport`) |
| `gui` | Окно eframe/egui: панель детали, 3D-вьюпорт, экспорт (feature `gui`) |
| `error` | Единый тип ошибок |
| `cli` | Командный интерфейс `qc` (clap): `demo`, `build`, `export`, `info`, `validate` |

## Использование

```bash
# Демо (то же, что без команды): куб 20×20×20 со сквозным отверстием r=5 → examples_output/demo.stp и demo.stl
cargo run --release -- demo

# Деталь из JSON → STEP (и при желании STL)
qc build examples/parts/cube.json -o cube.stp
qc build examples/parts/flange.json -o out/flange.stp --stl out/flange.stl

# Экспорт с явным форматом
qc export examples/parts/flange.json --format stl -o out/flange.stl

# Справка о детали и проверка без записи файлов
qc info examples/parts/flange.json
qc info examples/parts/flange.json --json
qc validate examples/parts/cube.json
```

Глобальные флаги: `--quiet` (без обычных сообщений), `--json` (машинный вывод в JSON).

Коды возврата: `0` — успех, `2` — ошибка модели/JSON, `3` — ошибка ядра (булевы операции, проверка STEP), `4` — ошибка ввода-вывода, `1` — прочее.

## Лицензия

MIT
