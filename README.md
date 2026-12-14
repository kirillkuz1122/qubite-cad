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

## Архитектура

| Модуль | Назначение |
|---|---|
| `kernel` | Примитивы (box, cylinder, sphere, cone) и трансформации |
| `boolean` | Объединение, вычитание, пересечение тел (OpenCASCADE) |
| `io` | Экспорт STEP и STL |
| `part` | Параметрическая модель детали (JSON) → тело |
| `error` | Единый тип ошибок |

## Использование

```bash
# Демо: куб 20×20×20 со сквозным отверстием r=5 → examples_output/demo.stp и demo.stl
cargo run --release
```

## Лицензия

MIT
