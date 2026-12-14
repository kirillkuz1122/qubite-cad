# Changelog

Все заметные изменения проекта. Формат — [Keep a Changelog](https://keepachangelog.com/ru/1.1.0/),
версии — [SemVer](https://semver.org/lang/ru/).

## [Не выпущено]

### Added
- Шаблоны печати: `enclosure` (корпус + крышка), `gridfinity-box`; `qc template list/expand/check`, `qc plate` (несколько деталей в один 3MF).
- Исправления по итогам ревью `docs/REVIEW.md` (3MF `place_on_bed`, MCP-модель без дублей, лимиты).

### Fixed
- `qc check-print`: базовые проверки манифолда, габаритов и объёма.

## [0.2.0] — 2026-12-14

### Added
- **MCP-сервер `qc-mcp`** (feature `mcp`): stdio JSON-RPC 2.0, песочница `--root`, 20 инструментов —
  `new_part`, `open_part`, `save_part`, `add_feature`, `update_feature`, `delete_feature`,
  `reorder_feature`, `freeze_feature`, `list_features`, `get_feature`, `evaluate`, `info`,
  `validate`, `export_step`, `export_stl`, `export_3mf`, `measure`, `render_snapshot`,
  `list_examples`, `get_example`. Подключается в Hermes как `qubite-cad`.
- **Таймлайн (schema v2)**: у фич `id`, `name`, `enabled`, `folder`; `Part.rollback`;
  `evaluate_report` со статусами фич; `qc timeline`, `qc feature add|edit|remove|move|enable|disable|rename|duplicate`,
  `qc rollback N|--end`; в GUI — таймлайн с подавлением, переименованием, удалением и маркером отката.
- **Фичи печати**: `hole` (сквозное/глухое), `shell` (оболочка), `fillet_edges`/`chamfer_edges`
  с выбором рёбер (`indices`/`at`/`dir`), `linear_pattern`, `mirror`, `extrude` с `symmetric` и
  `on_plane` (`xy`/`xz`/`yz`).
- **Эскиз → 3D**: `sketch_extrude` (LM-решатель ограничений), `revolve` (тело вращения).
- **3MF**: `qc export -f 3mf`, `--parts N`, `--place-on-bed`, свой OPC/ZIP-writer без зависимостей.
- **`qc check-print`**: манифолд, объём, габариты, стол, треугольники; exit 5 при провале.
- **OrcaSlicer**: `qc slice` (внешний процесс OrcaSlicer CLI), `qc gcode-info` (слои/время/пластик/цена),
  панель «Печать» в GUI.
- `docs/ideas/` — план развития (204 задачи, 12 файлов, `ROADMAP.md`), `docs/REVIEW.md` — независимое ревью.
- `examples/mcp_demo.py` — демо сборки кронштейна через MCP.
- CI: джоб MCP; релиз собирается на Ubuntu 22.04 (glibc 2.35), в архив входят `qubite-cad`, `qc-gui`, `qc-mcp`.

### Fixed
- Релизный бинарник запускается на Debian 13 / Ubuntu 22.04 / Arch (сборка на glibc 2.35 вместо 2.43).
- Два новых линта Rust 1.99 в `viewport.rs`.

## [0.1.0] — 2026-12-14

### Added
- Первый вертикальный срез: `qubite-cad` (CLI `qc`) и `qc-gui` (eframe/egui); ядро `cadrum`/OCCT 8.0.2.
- Примитивы (`box`, `cylinder`, `sphere`, `cone`), булевы операции, `fillet_all`/`chamfer_all`.
- `extrude` из 2D-профилей (`circle`, `polygon`, `plate`), `fillet`/`chamfer` в `part.json`.
- Экспорт STEP (с обратной проверкой) и STL; `qc demo/build/export/info/validate`.
- 2D-скетчер с ограничениями, offscreen-рендер вьюпорта (wgpu/egui), редактируемый GUI.
- CI в GitHub Actions, релиз `v0.1.0`.
