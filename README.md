# Qubite CAD

Параметрический CAD для Linux на Rust. Ядро — [cadrum](https://github.com/lzpel/cadrum) со статически слинкованным headless [OpenCASCADE](https://dev.opencascade.org/) 8.0.2.

Цель проекта — быстрый и лёгкий инструмент твердотельного моделирования: примитивы, булевы операции, параметрическая история фич, экспорт STEP/STL. Без облака, без телеметрии, без Electron.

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

## Архитектура

| Модуль | Назначение |
|---|---|
| `kernel` | Примитивы (box, cylinder, sphere, cone) и трансформации |
| `boolean` | Объединение, вычитание, пересечение тел (OpenCASCADE) |
| `io` | Экспорт STEP и STL |
| `part` | Параметрическая модель детали (JSON) → тело |
| `viewport` | Offscreen-рендер без окна: камера, сетка из `Solid`, PNG (feature `viewport`) |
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
